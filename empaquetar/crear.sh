#!/bin/sh
# Crea el instalador desde Linux. Necesita Rust con el destino x86_64-pc-windows-gnu, mingw-w64 y NSIS.
set -e
cd "$(dirname "$0")/.."
destino=${CARGO_TARGET_DIR:-target}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --target x86_64-pc-windows-gnu
python3 empaquetar/licencias.py "$destino/licencias.txt"
exe=$destino/x86_64-pc-windows-gnu/release/espejo-iphone.exe
makensis -V2 -INPUTCHARSET UTF8 -DVERSION="$version" -DPROGRAMA="$(realpath "$exe")" \
  -DLICENCIAS="$(realpath "$destino/licencias.txt")" -DTAMANO=$(($(stat -c %s "$exe") / 1024)) \
  -DSALIDA="$PWD/Instalar iRob Screen $version.exe" empaquetar/instalador.nsi
ls -l "Instalar iRob Screen $version.exe"
