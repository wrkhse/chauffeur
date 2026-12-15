#!/bin/sh
# Build the Chauffeur release tarball for the Harbor containers' platform:
#
#   sh bench/harbor/build.sh [OUT]
#
# The daemon is compiled in a Rust container of Docker's own architecture
# (Debian bookworm, as the task image), the plugin bundle on this machine, and
# scripts/package.mjs packs both with the shipped skills into
# OUT/chauffeur-<version>-linux-<arch>.tar.gz (OUT defaults to bench/harbor/dist).
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-$root/bench/harbor/dist}
case $(docker info --format '{{.Architecture}}') in
  aarch64 | arm64) target=linux-arm64 ;;
  x86_64 | amd64) target=linux-x64 ;;
  *) echo "build.sh: unsupported Docker architecture" >&2; exit 1 ;;
esac

docker run --rm \
  -v "$root:/src:ro" \
  -v chauffeur-bench-cargo:/usr/local/cargo/registry \
  -v chauffeur-bench-target:/target \
  -e CARGO_TARGET_DIR=/target \
  -w /src \
  rust:1-bookworm \
  cargo build --release --locked -p chauffeur-cli

mkdir -p "$out"
# Docker reads a relative -v source as a volume name, so make it absolute.
out=$(cd "$out" && pwd)
binary=$out/chauffeur-$target
docker run --rm -v chauffeur-bench-target:/target -v "$out:/out" debian:bookworm-slim \
  cp /target/release/chauffeur "/out/chauffeur-$target"

(cd "$root/adapters/opencode" && npm ci --ignore-scripts --silent && npm run --silent build)
# macOS tar would add AppleDouble ._ files, which the daemon reads as rules.
COPYFILE_DISABLE=1 node "$root/scripts/package.mjs" tarball --target "$target" --binary "$binary" --out "$out"
rm -f "$binary"
