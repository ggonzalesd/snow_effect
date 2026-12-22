#!/usr/bin/env bash
# Compila, prueba y empaqueta un binario en dist/.
# Uso: scripts/package.sh <x86_64|aarch64|riscv64> <gpu|cpu>
# Pensado para Ubuntu 24.04 x86_64 con los paquetes que instala ci.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

# glibc más nueva que puede exigir el binario con GPU (Ubuntu 22.04, Debian 12).
MAX_GLIBC=2.35

arch=${1:?falta la arquitectura}
flavor=${2:?falta la variante}

case $arch in
x86_64 | aarch64) rust_arch=$arch ;;
riscv64) rust_arch=riscv64gc ;;
*) echo "arquitectura desconocida: $arch" >&2; exit 2 ;;
esac

case $flavor in
gpu) target=$rust_arch-unknown-linux-gnu features=() name=snoweffect ;;
cpu) target=$rust_arch-unknown-linux-musl features=(--no-default-features) name=snoweffect-cpu ;;
*) echo "variante desconocida: $flavor" >&2; exit 2 ;;
esac

export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_GNU_LINKER=riscv64-linux-gnu-gcc
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_LINKER=rust-lld

rustup target add "$target"
cargo build --locked --release "${features[@]}" --target "$target"
bin=${CARGO_TARGET_DIR:-target}/$target/release/snoweffect

if [ "$flavor" = gpu ]; then
    glibc=$(objdump -T "$bin" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)
    glibc=${glibc#GLIBC_}
    echo "glibc mínima: $glibc"
    if [ "$(printf '%s\n' "$glibc" "$MAX_GLIBC" | sort -V | tail -1)" != "$MAX_GLIBC" ]; then
        echo "exige glibc $glibc, más nueva que $MAX_GLIBC" >&2
        exit 1
    fi
elif readelf -d "$bin" | grep -q NEEDED; then
    echo "el binario de CPU debería ser estático" >&2
    exit 1
fi

run=()
if [ "$arch" != x86_64 ]; then
    run=("qemu-$arch-static" -L "/usr/$arch-linux-gnu")
fi
"${run[@]}" "$bin" --version
picture=$("${run[@]}" "$bin" --mode drift --seed 1 --snapshot 60 --size 60x12)
echo "$picture"
grep -q '▀' <<<"$picture" || { echo "no se acumuló nieve" >&2; exit 1; }

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
package=$name-v$version-linux-$arch
rm -rf "dist/$package"
mkdir -p "dist/$package"
cp "$bin" README.md LICENSE "dist/$package/"
tar -C dist --owner=0 --group=0 -czf "dist/$package.tar.gz" "$package"
rm -r "dist/$package"
echo "dist/$package.tar.gz"
