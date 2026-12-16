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

# Base images are pinned by digest, so a re-pushed tag cannot change the
# binary trials run. To refresh: docker buildx imagetools inspect <tag>.
RUST_IMAGE=rust:1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85
DEBIAN_IMAGE=debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e

docker run --rm \
  -v "$root:/src:ro" \
  -v chauffeur-bench-cargo:/usr/local/cargo/registry \
  -v chauffeur-bench-target:/target \
  -e CARGO_TARGET_DIR=/target \
  -w /src \
  "$RUST_IMAGE" \
  cargo build --release --locked -p chauffeur-cli

mkdir -p "$out"
# Docker reads a relative -v source as a volume name, so make it absolute.
out=$(cd "$out" && pwd)
binary=$out/chauffeur-$target
docker run --rm -v chauffeur-bench-target:/target -v "$out:/out" "$DEBIAN_IMAGE" \
  cp /target/release/chauffeur "/out/chauffeur-$target"

(cd "$root/adapters/opencode" && npm ci --ignore-scripts --silent && npm run --silent build)
# macOS tar would add AppleDouble ._ files, which the daemon reads as rules.
COPYFILE_DISABLE=1 node "$root/scripts/package.mjs" tarball --target "$target" --binary "$binary" --out "$out"
rm -f "$binary"
