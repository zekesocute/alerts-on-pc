#!/usr/bin/env bash
set -euo pipefail
repo="$(realpath "$(dirname "$0")/../..")"
# Capture checkout provenance before any build or packaging directory changes.
if [[ -n "${GITHUB_WORKSPACE:-}" && "$(realpath "$GITHUB_WORKSPACE")" == "$repo" ]]; then
  # Command-scoped exception for the exact controlled CI workspace only.
  source_commit="$(git -c safe.directory="$repo" -C "$repo" rev-parse --verify HEAD)"
else
  source_commit="$(git -C "$repo" rev-parse --verify HEAD)"
fi
[[ "$source_commit" =~ ^[0-9a-f]{40}$ ]]
[[ -z "${GITHUB_SHA:-}" || "$source_commit" == "$GITHUB_SHA" ]]
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export CARGO_TARGET_DIR="$work/target"
export RUSTFLAGS="-C target-cpu=x86-64"
cd "$repo"
AOSP_ORIGINAL_FIXTURE="$repo/packaging/arch/files/usr/share/alerts-on-pc/alarm.ogg" ORDINARY_DIAGNOSTIC_FIXTURE="$repo/packaging/arch/files/usr/share/alerts-on-pc/diagnostic.wav" cargo test --locked
cargo build --release --locked
cmake -S visual -B "$work/visual" -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_FLAGS="-march=x86-64 -mtune=generic"
cmake --build "$work/visual"
# Disallow output that explicitly requires a newer ISA level.
for f in "$work/target/release/local-emergency-alert" "$work/visual/nws-alert-visual"; do
 readelf -n "$f" | grep -E 'ISA needed:.*x86-64-v[234]' && { echo 'Non-baseline output; refusing generic release.' >&2;exit 1; } || true
 ldd "$f" | tee -a "$work/ldd.txt"
done
! grep -q 'not found' "$work/ldd.txt"
cp -a packaging/arch/files "$work/staging"
[[ "$(sha256sum "$work/staging/usr/share/alerts-on-pc/alarm.ogg" | cut -d' ' -f1)" == 2418cf51fcab4b4cb1d1171f9fad9ee65f26a9866840324c22685acaf41761b7 ]]
[[ "$(sha256sum "$work/staging/usr/share/alerts-on-pc/diagnostic.wav" | cut -d' ' -f1)" == 864b0fe1e6141f6c2a0929b27b4544021b599704818eb7e7a8728a8b4af669c4 ]]
install -Dm755 "$work/target/release/local-emergency-alert" "$work/staging/usr/bin/alerts-on-pc"
install -Dm755 "$work/visual/nws-alert-visual" "$work/staging/usr/lib/alerts-on-pc/nws-alert-visual"
install -Dm644 LICENSE "$work/staging/usr/share/licenses/alerts-on-pc/MIT.txt"
install -Dm644 DEPENDENCIES.md "$work/staging/usr/share/licenses/alerts-on-pc/DEPENDENCIES.md"
cargo metadata --locked --format-version 1 > "$work/metadata.json"
python packaging/arch/licenses.py "$work/metadata.json" "$work/staging/usr/share/licenses/alerts-on-pc/crates"
bash -n "$work/staging/usr/bin/alerts-on-pc-setup"
"$work/staging/usr/bin/alerts-on-pc-setup" --help
cp packaging/arch/PKGBUILD "$work/PKGBUILD"
(cd "$work"; makepkg --nodeps --noconfirm --cleanbuild)
dest="$repo/dist";mkdir -p "$dest"
cp "$work/"*.pkg.tar.zst "$dest/"
cp "$work/ldd.txt" "$dest/"
pacman -Q > "$dest/build-packages.txt"
printf '%s\n' "$source_commit" > "$dest/source-commit.txt"
(cd "$dest";sha256sum *.pkg.tar.zst > SHA256SUMS)
