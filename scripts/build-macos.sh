#!/bin/bash
set -euo pipefail
umask 077

fail() { printf 'SAIRN build: %s\n' "$*" >&2; exit 1; }

root=$(cd -P -- "$(dirname -- "$0")/.." && pwd -P)
usage='usage: build-macos.sh /absolute/output [arm64|x64 [PREBUILT_JCODE]]'
if [[ $# == 1 && "$1" == --help ]]; then printf '%s\n' "$usage"; exit 0; fi
output=${1:-}
[[ $(uname -s) == Darwin && $# -le 3 && "$output" == /* ]] || fail "$usage"
if [[ ! -e "$output" && ! -L "$output" ]]; then mkdir -- "$output"; fi
[[ -d "$output" && -O "$output" && ! -L "$output" && -z "$(ls -A -- "$output")" ]] || fail 'output must be an empty, owned directory'
output=$(cd -P -- "$output" && pwd -P)
chmod 700 "$output"
architecture=${2:-$(uname -m)}
case "$architecture" in
    arm64) target=aarch64-apple-darwin ;;
    x64|x86_64) architecture=x64; target=x86_64-apple-darwin ;;
    *) fail "unsupported architecture: $architecture" ;;
esac

prebuilt=${3:-}
if [[ $# == 3 ]]; then
    [[ "$prebuilt" == /* && -f "$prebuilt" && -O "$prebuilt" && ! -L "$prebuilt" && -x "$prebuilt" &&
       $(/usr/bin/stat -f %l "$prebuilt") == 1 && $(/usr/bin/lipo -archs "$prebuilt") == "${target%-apple-darwin}" ]] ||
        fail 'invalid prebuilt native Jcode path'
    /usr/bin/codesign --verify --strict "$prebuilt"
    quarantine=$(/usr/bin/xattr -px com.apple.quarantine "$prebuilt")
    prebuilt_sha=$(shasum -a 256 "$prebuilt")
fi

toolchain=1.100.1
jcode_revision=bd3c2a49736bae1c603835f88a82d952dcf20bb1
for program in git rustup cargo node npm; do command -v "$program" >/dev/null || fail "missing $program"; done
/usr/bin/xcrun --find clang >/dev/null || fail 'install Xcode Command Line Tools'
node "$root/scripts/sync-release-versions.mjs"
version=$(node -p 'require(process.argv[1]).desktop' "$root/release-versions.json")
rustup toolchain install "$toolchain" --profile minimal --target "$target" --no-self-update

signing_identity=${SAIRN_APPLE_SIGNING_IDENTITY:--}
if [[ "$signing_identity" != - ]]; then
    [[ "$signing_identity" == 'Developer ID Application:'* && -n "${SAIRN_APPLE_NOTARY_PROFILE:-}" ]] ||
        fail 'distribution requires a Developer ID Application identity and SAIRN_APPLE_NOTARY_PROFILE'
fi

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
if [[ -n "$prebuilt" ]]; then
    [[ "$signing_identity" == - ]] || fail 'prebuilt Jcode is only supported for the local suite build'
    /usr/bin/ditto --qtn "$prebuilt" "$runtime/jcode"
    [[ $(/usr/bin/xattr -px com.apple.quarantine "$runtime/jcode") == "$quarantine" ]] || fail 'prebuilt Jcode quarantine changed'
    copied_sha=$(shasum -a 256 "$runtime/jcode")
    [[ ${copied_sha%% *} == "${prebuilt_sha%% *}" ]] || fail 'prebuilt Jcode changed during copy'
    license=$root/third_party/JCODE-LICENSE.txt
else
    jcode_source=$scratch/jcode
    git init -q "$jcode_source"
    repository=${SAIRN_JCODE_SOURCE_CACHE:-https://github.com/1jehuang/jcode.git}
    if [[ "$repository" != https://github.com/1jehuang/jcode.git ]]; then
        [[ "$repository" == /* && -d "$repository" && -O "$repository" ]] || fail 'invalid local Jcode source cache'
    fi
    GIT_TERMINAL_PROMPT=0 git -C "$jcode_source" -c core.hooksPath=/dev/null -c http.lowSpeedLimit=1024 -c http.lowSpeedTime=45 fetch --no-tags --depth 1 "$repository" "$jcode_revision"
    git -C "$jcode_source" -c core.hooksPath=/dev/null checkout -q --detach FETCH_HEAD
    [[ $(git -C "$jcode_source" rev-parse HEAD) == "$jcode_revision" ]] || fail 'unexpected Jcode revision'
    git -C "$jcode_source" apply --unidiff-zero "$root/third_party/jcode-v1.4.0-stdin.patch" "$root/third_party/jcode-v1.4.0-stdin-no-logs.patch"
    (
        cd -- "$jcode_source"
        CARGO_TARGET_DIR="$target_dir/jcode" CARGO_BUILD_RUSTC_WRAPPER= RUSTC_WRAPPER= \
            JCODE_RELEASE_BUILD=1 JCODE_CI_BUILD=1 JCODE_BUILD_SEMVER=1.4.0-sairn.1 \
            cargo "+$toolchain" build --locked --release --target "$target" --no-default-features --features pdf -p jcode --bin jcode
    )
    install -m 700 "$target_dir/jcode/$target/release/jcode" "$runtime/jcode"
    sign_binary "$runtime/jcode"
    license=$jcode_source/LICENSE
fi
jcode_sha=$(shasum -a 256 "$runtime/jcode")
export SAIRN_MACOS_JCODE_SHA256=${jcode_sha%% *}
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
install -m 600 "$license" "$runtime/JCODE-LICENSE.txt"
(
    cd -- "$root/desktop-tauri"
    npm ci --no-audit --no-fund
    APPLE_SIGNING_IDENTITY="$signing_identity" npm run tauri -- build --ci --target "$target" --bundles app
    npm exec -- astryx doctor --built dist > "$scratch/astryx.log" 2>&1 || { tail -50 "$scratch/astryx.log" >&2; exit 1; }
)
/usr/bin/ditto "$target_dir/$target/release/bundle/macos/SAIRN.app" "$output/SAIRN.app"
/usr/bin/codesign --verify --deep --strict "$output/SAIRN.app"
for binary in "$runtime/sairn" "$runtime/agent-social-runtime" "$runtime/agent-social-worker" "$runtime/jcode" "$output/SAIRN.app/Contents/MacOS/sairn-desktop"; do
    [[ $(/usr/bin/lipo -archs "$binary") == "${target%-apple-darwin}" || $(/usr/bin/lipo -archs "$binary") == "$architecture" ]] ||
        fail "incorrect architecture in $binary"
done
if [[ "$signing_identity" != - ]]; then
    notary_archive=$scratch/notarization.zip
    drop=$scratch/distribution
    mkdir -- "$drop"
    /usr/bin/ditto "$output/SAIRN.app" "$drop/SAIRN.app"
    /usr/bin/ditto "$runtime" "$drop/runtime"
    /usr/bin/ditto -c -k --keepParent "$drop" "$notary_archive"
    /usr/bin/xcrun notarytool submit "$notary_archive" --keychain-profile "$SAIRN_APPLE_NOTARY_PROFILE" --wait --output-format json > "$scratch/notarization.json"
    node -e 'const result=JSON.parse(require("node:fs").readFileSync(process.argv[1],"utf8")); if(result.status!=="Accepted") process.exit(1)' "$scratch/notarization.json"
    /usr/bin/xcrun stapler staple "$output/SAIRN.app"
    /usr/bin/xcrun stapler validate "$output/SAIRN.app"
    /usr/bin/syspolicy_check distribution "$output/SAIRN.app"
    packages=$output/packages
    runtime_archive=sairn-runtime-macos-$architecture.tar.gz
    desktop_archive=sairn-desktop-macos-$architecture.zip
    mkdir -- "$packages"
    (
        cd -- "$runtime"
        files=(sairn agent-social-runtime agent-social-worker jcode activate-rust-runtime-macos.sh JCODE-LICENSE.txt release.json)
        printf '{"version":"%s","arch":"%s","jcode_revision":"%s"}\n' "$version" "$architecture" "$jcode_revision" > release.json
        shasum -a 256 "${files[@]}" > SHA256SUMS.txt
        /usr/bin/tar --no-mac-metadata -czf "$packages/$runtime_archive" "${files[@]}" SHA256SUMS.txt
    )
    /usr/bin/ditto -c -k --norsrc --keepParent "$output/SAIRN.app" "$packages/$desktop_archive"
    /usr/bin/ditto -x -k "$packages/$desktop_archive" "$scratch/verify-package"
    /usr/bin/codesign --verify --deep --strict "$scratch/verify-package/SAIRN.app"
    /usr/bin/xcrun stapler validate "$scratch/verify-package/SAIRN.app"
    (cd -- "$packages" && shasum -a 256 "$runtime_archive" "$desktop_archive" > "macos-$architecture.sha256")
fi
printf 'SAIRN %s artifacts: %s\n' "$architecture" "$output"
