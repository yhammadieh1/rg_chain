#!/usr/bin/env bash
set -euo pipefail

# Build a fully static Linux x86_64 binary with zero runtime dependencies.
# Prerequisites on your Linux build host:
#   rustup target add x86_64-unknown-linux-musl
#   sudo apt install musl-tools   # (or yum install musl-gcc)

TARGET="x86_64-unknown-linux-musl"

echo "Building rg-chain for ${TARGET}..."
cargo build --release --target "${TARGET}"

BIN="target/${TARGET}/release/rg-chain"
echo "Built: ${BIN}"
ls -lh "${BIN}"
file "${BIN}" || true
