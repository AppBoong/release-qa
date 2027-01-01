#!/bin/sh
# 아이폰 조작 도구(qaphone)를 이 Mac에서 빌드해 ~/.release-qa/bin 에 둔다.
set -eu
here=$(cd "$(dirname "$0")/../device" && pwd)
home=${RELEASE_QA_HOME:-$HOME/.release-qa}
bin=$home/bin/qaphone
want=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -1)

if [ -x "$bin" ] && [ "$("$bin" version 2>/dev/null)" = "$want" ]; then
  echo "준비됨: $bin ($want)"
  exit 0
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust가 없다. 'brew install rust'로 설치한 뒤 다시 실행한다." >&2
  exit 1
fi
minor=$(cargo --version | sed 's/cargo 1\.\([0-9]*\).*/\1/')
if [ "$minor" -lt 89 ]; then
  echo "Rust 1.89 이상이 필요하다($(cargo --version)). 'brew upgrade rust' 또는 'rustup update' 뒤 다시 실행한다." >&2
  exit 1
fi
build=$home/build
CARGO_TARGET_DIR=$build cargo build --release --locked --manifest-path "$here/Cargo.toml"
mkdir -p "$home/bin"
cp "$build/release/qaphone" "$bin"
rm -rf "$build"
echo "준비됨: $bin ($want)"
