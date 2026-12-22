# `rg-chain`

A fast, general-purpose, rule-driven **transitive log correlation** CLI built in Rust on top of `ripgrep`'s core search crates (`memchr`, `aho-corasick`, `regex`, `bstr`) and pure-Rust streaming gzip decompression (`flate2`).

It reads plain text and `.gz` logs strictly **read-only**, compiles to a single static Linux binary (`x86_64-unknown-linux-musl`), and ships with an embedded man page (`rg-chain --man`) plus `--help`.

## Project Layout

```text
rg-chain/
├── Cargo.toml
├── build-linux-musl.sh      # Static Linux musl release build script
├── man/
│   └── rg-chain.1           # Full troff man page (also embedded via --man)
├── rules/
│   ├── telecom-binary.toml  # Telecom binary traces (CallID / smppId / Obj ID)
│   ├── java-core.toml       # Java service logs (callId / smppId / worker thread)
│   └── generic-trace-id.toml
└── src/
    ├── main.rs              # CLI (clap), --help, --man
    ├── config.rs            # TOML rule schema, ad-hoc rule builder, time parsing
    ├── io.rs                # Read-only plain & multi-member .gz line streamer
    └── engine.rs            # Fixed-point global rounds + per-file window ring buffer
```

## Build via GitHub Actions (Ubuntu 24/26 & RHEL 8/9)

This repo builds a universal static `x86_64-unknown-linux-musl` binary in [.github/workflows/build.yml](.github/workflows/build.yml) and smoke-tests it inside real containers for:
- **Ubuntu 24.04** (`rg-chain-ubuntu-24-x86_64`)
- **Ubuntu 26.04** (`rg-chain-ubuntu-26-x86_64`)
- **RHEL 8 / UBI 8** (`rg-chain-rhel-8-x86_64`)
- **RHEL 9 / UBI 9** (`rg-chain-rhel-9-x86_64`)

Push updates (and optional release tags) from Windows with:

```powershell
# Push a normal patch (builds & uploads verified artifacts for all 4 distros)
.\push-patch.ps1 -Message "fix: describe your change"

# Push a tagged release (also publishes a GitHub Release with the tarball + SHA256SUMS.txt)
.\push-patch.ps1 -Message "release: v0.1.0" -Tag "v0.1.0"
```

## Build Locally (Linux Static Binary)

Run on a Linux host with Rust installed:

```bash
rustup target add x86_64-unknown-linux-musl
./build-linux-musl.sh
```

The static binary will be at `target/x86_64-unknown-linux-musl/release/rg-chain`. Copy it to any Linux server with `scp` — no runtime dependencies or package installs required.

## Install / View the Man Page

```bash
# View directly from the binary (no install needed):
rg-chain --man | man -l -

# Or install system-wide:
sudo install -m 0644 man/rg-chain.1 /usr/local/share/man/man1/
man rg-chain
```

## Usage Examples

```bash
# 1. Telecom binary traces (MSISDN -> CallID/smppId global + Obj ID bounded 2s window)
rg-chain --rule rules/telecom-binary.toml \
  --seed 123456789012 \
  --from "2026-12-20 12:04:00" --to "2026-12-20 12:06:00" \
  trace*.log.gz -o case_trace.log

# 2. Java core logs
rg-chain --rule rules/java-core.toml \
  --seed 123456789012 \
  --from "20.12.2026 12:04:00" --to "20.12.2026 12:06:00" \
  *.log.gz

# 3. Quick ad-hoc one-liner (no TOML file)
rg-chain --seed 123456789012 \
  --extract 'Obj ID\s*=\s*(\d+)' \
  --window 2s \
  --stop-when 'St:\s*0\s+NUL' \
  trace*.log.gz
```
