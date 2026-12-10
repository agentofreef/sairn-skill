#!/bin/bash
set -euo pipefail
umask 077

fail() { printf 'SAIRN build: %s\n' "$*" >&2; exit 1; }

root=$(cd -P -- "$(dirname -- "$0")/.." && pwd -P)
usage='usage: build-macos.sh /absolute/output [arm64|x64 [OFFICIAL_JCODE]]'
if [[ $# == 1 && "$1" == --help ]]; then printf '%s\n' "$usage"; exit 0; fi
output=${1:-}
[[ $(uname -s) == Darwin && $# -le 3 && "$output" == /* ]] || fail "$usage"
architecture=${2:-$(uname -m)}
case "$architecture" in
    arm64) target=aarch64-apple-darwin; machine=arm64; jcode_asset=jcode-macos-aarch64.tar.gz ;;
    x64|x86_64) architecture=x64; target=x86_64-apple-darwin; machine=x86_64; jcode_asset=jcode-macos-x86_64.tar.gz ;;
    *) fail "unsupported architecture: $architecture" ;;
esac

for program in rustup cargo node npm; do command -v "$program" >/dev/null || fail "missing $program"; done
jcode_pin=$(node -e '
    const {tag, targets} = require(process.argv[1]);
    const pin = targets?.[`macos-${process.argv[2]}`];
    const digest = /^[a-f0-9]{64}$/;
    if (typeof tag !== "string" || !/^v(0|[1-9][0-9]{0,19})(\.(0|[1-9][0-9]{0,19})){2}$/.test(tag)
        || pin?.name !== process.argv[3]
        || typeof pin.sha256 !== "string" || !digest.test(pin.sha256)
        || typeof pin.binary_sha256 !== "string" || !digest.test(pin.binary_sha256)) process.exit(1);
    console.log(`${tag} ${pin.binary_sha256}`);
' "$root/skills/sairn-init/scripts/jcode-release.json" "$architecture" "$jcode_asset") || fail 'no approved upstream Jcode pin for this architecture'
read -r jcode_tag jcode_sha <<< "$jcode_pin"
if [[ $# == 3 ]]; then
    official_jcode=$3
    [[ "$official_jcode" == /* && -f "$official_jcode" && -O "$official_jcode" && ! -L "$official_jcode" && -x "$official_jcode" &&
       $(/usr/bin/stat -f %l "$official_jcode") == 1 && $(/usr/bin/lipo -archs "$official_jcode") == "$machine" ]] ||
        fail 'invalid official native Jcode path'
    actual_jcode_sha=$(shasum -a 256 "$official_jcode")
    [[ ${actual_jcode_sha%% *} == "$jcode_sha" ]] || fail 'official Jcode executable SHA-256 mismatch'
    /usr/bin/codesign --verify --strict "$official_jcode"
    quarantine=$(/usr/bin/xattr -p com.apple.quarantine "$official_jcode") || fail 'official Jcode lacks download quarantine'
    quarantine_flags=${quarantine%%;*}
    [[ "$quarantine_flags" =~ ^[a-fA-F0-9]{4}$ ]] && ((16#$quarantine_flags & 1)) || fail 'official Jcode lacks download quarantine'
fi

if [[ ! -e "$output" && ! -L "$output" ]]; then mkdir -- "$output"; fi
[[ -d "$output" && -O "$output" && ! -L "$output" && -z "$(ls -A -- "$output")" ]] || fail 'output must be an empty, owned directory'
output=$(cd -P -- "$output" && pwd -P)
chmod 700 "$output"

signing_identity=${SAIRN_APPLE_SIGNING_IDENTITY:--}
notary_prepare=${SAIRN_APPLE_NOTARY_PREPARE:-0}
[[ "$notary_prepare" == 0 || "$notary_prepare" == 1 ]] || fail 'SAIRN_APPLE_NOTARY_PREPARE must be 0 or 1'
if [[ "$signing_identity" != - ]]; then
    [[ "$signing_identity" == 'Developer ID Application:'* ]] || fail 'release signing requires a Developer ID Application identity'
    [[ "$notary_prepare" == 1 || -n "${SAIRN_APPLE_NOTARY_PROFILE:-}" ]] || fail 'set SAIRN_APPLE_NOTARY_PROFILE or use notarization preparation mode'
elif [[ "$notary_prepare" == 1 ]]; then
    fail 'notarization preparation requires Developer ID signing'
fi

toolchain=1.100.1
/usr/bin/xcrun --find clang >/dev/null || fail 'install Xcode Command Line Tools'
node "$root/scripts/sync-release-versions.mjs"
version=$(node -p 'require(process.argv[1]).desktop' "$root/release-versions.json")
rustup toolchain install "$toolchain" --profile minimal --target "$target" --no-self-update

scratch=$(mktemp -d "$output/.build.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
target_dir=${CARGO_TARGET_DIR:-"$root/target/macos"}
mkdir -p -- "$target_dir" "$output/runtime"
target_dir=$(cd -P -- "$target_dir" && pwd -P)
sign_binary() {
    if [[ "$signing_identity" == - ]]; then
        /usr/bin/codesign --verify --strict "$1" 2>/dev/null || /usr/bin/codesign --sign - "$1"
    else
        /usr/bin/codesign --force --options runtime --timestamp --sign "$signing_identity" "$1"
    fi
    /usr/bin/codesign --verify --strict "$1"
}
runtime=$output/runtime
export SAIRN_MACOS_JCODE_SHA256="$jcode_sha"
export CARGO_TARGET_DIR="$target_dir" RUSTUP_TOOLCHAIN="$toolchain"
(
    cd -- "$root"
    cargo build --locked --release --target "$target" --manifest-path native-daemon/Cargo.toml --features native-worker --bin agent-social-runtime --bin agent-social-worker
    cargo build --locked --release --target "$target" --manifest-path native-cli/Cargo.toml --bin sairn
)
for binary in sairn agent-social-runtime agent-social-worker; do
    install -m 700 "$target_dir/$target/release/$binary" "$runtime/$binary"
    sign_binary "$runtime/$binary"
done
install -m 700 "$root/scripts/activate-rust-runtime-macos.sh" "$runtime/activate-rust-runtime-macos.sh"
install -m 600 "$root/third_party/JCODE-LICENSE.txt" "$runtime/JCODE-LICENSE.txt"
(
    cd -- "$root/desktop-tauri"
    npm ci --no-audit --no-fund
    APPLE_SIGNING_IDENTITY="$signing_identity" npm run tauri -- build --ci --target "$target" --bundles app
    npm exec -- astryx doctor --built dist > "$scratch/astryx.log" 2>&1 || { tail -50 "$scratch/astryx.log" >&2; exit 1; }
)
/usr/bin/ditto "$target_dir/$target/release/bundle/macos/SAIRN.app" "$output/SAIRN.app"
chmod -R a+rX "$output/SAIRN.app"
/usr/bin/codesign --verify --deep --strict "$output/SAIRN.app"
for binary in "$runtime/sairn" "$runtime/agent-social-runtime" "$runtime/agent-social-worker" "$output/SAIRN.app/Contents/MacOS/sairn-desktop"; do
    [[ $(/usr/bin/lipo -archs "$binary") == "$machine" ]] || fail "incorrect architecture in $binary"
done
runtime_files=(sairn agent-social-runtime agent-social-worker activate-rust-runtime-macos.sh JCODE-LICENSE.txt release.json)
(
    cd -- "$runtime"
    printf '{"version":"%s","arch":"%s","jcode_tag":"%s","jcode_sha256":"%s"}\n' \
        "$version" "$architecture" "$jcode_tag" "$jcode_sha" > release.json
    shasum -a 256 "${runtime_files[@]}" > SHA256SUMS.txt
)
if [[ "$signing_identity" != - ]]; then
    notary_archive=$scratch/notarization.zip
    if [[ "$notary_prepare" == 1 ]]; then notary_archive=$output/notarization.zip; fi
    drop=$scratch/distribution
    mkdir -p -- "$drop/runtime"
    /usr/bin/ditto "$output/SAIRN.app" "$drop/SAIRN.app"
    for file in "${runtime_files[@]}" SHA256SUMS.txt; do
        /usr/bin/ditto "$runtime/$file" "$drop/runtime/$file"
    done
    chmod -R a+rX "$drop/runtime"
    /usr/bin/ditto -c -k --keepParent "$drop" "$notary_archive"
    if [[ "$notary_prepare" == 1 ]]; then
        printf 'SAIRN %s signed submission archive (not notarized): %s\n' "$architecture" "$notary_archive"
        exit 0
    fi
    /usr/bin/xcrun notarytool submit "$notary_archive" --keychain-profile "$SAIRN_APPLE_NOTARY_PROFILE" --wait --output-format json > "$output/notarization.json"
    node -e 'const result=JSON.parse(require("node:fs").readFileSync(process.argv[1],"utf8")); if(result.status!=="Accepted") process.exit(1)' "$output/notarization.json"
    /usr/bin/xcrun stapler staple "$output/SAIRN.app"
    /usr/bin/xcrun stapler validate "$output/SAIRN.app"
    /usr/bin/syspolicy_check distribution "$output/SAIRN.app"
fi
packages=$output/packages
runtime_archive=sairn-runtime-macos-$architecture.tar.gz
desktop_archive=sairn-desktop-macos-$architecture.zip
mkdir -- "$packages"
(
    cd -- "$runtime"
    /usr/bin/tar --no-mac-metadata -czf "$packages/$runtime_archive" "${runtime_files[@]}" SHA256SUMS.txt
)
/usr/bin/ditto -c -k --norsrc --keepParent "$output/SAIRN.app" "$packages/$desktop_archive"
/usr/bin/ditto -x -k "$packages/$desktop_archive" "$scratch/verify-package"
/usr/bin/codesign --verify --deep --strict "$scratch/verify-package/SAIRN.app"
if [[ "$signing_identity" != - ]]; then
    /usr/bin/xcrun stapler validate "$scratch/verify-package/SAIRN.app"
fi
(cd -- "$packages" && shasum -a 256 "$runtime_archive" "$desktop_archive" > "macos-$architecture.sha256")
printf 'SAIRN %s artifacts: %s\n' "$architecture" "$output"
