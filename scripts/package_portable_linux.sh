#!/usr/bin/env bash
# Empacota o AudioSync Mux em uma pasta 100% autocontida e portátil para Linux x86_64
# (inclui binário estático do ffmpeg + ffprobe + ffplay dentro de ./bin/, sem requisitos externos).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist/audiosync-mux-linux"

echo "==> Compilando AudioSync Mux (release)..."
cd "$ROOT_DIR"
cargo build --release

rm -rf "$DIST_DIR"
mkdir -p "$DIST_DIR/bin"
cp "$ROOT_DIR/target/release/audiosync-mux" "$DIST_DIR/audiosync-mux"
chmod +x "$DIST_DIR/audiosync-mux"
cp "$ROOT_DIR/README.md" "$ROOT_DIR/AI_API_GUIDE.md" "$DIST_DIR/"

echo "==> Baixando FFmpeg estático portátil (BtbN GPL Linux x86_64)..."
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

FFMPEG_URL="https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz"
curl -L --fail --progress-bar "$FFMPEG_URL" -o "$TMP_DIR/ffmpeg.tar.xz"
tar -xf "$TMP_DIR/ffmpeg.tar.xz" -C "$TMP_DIR"

FF_BIN_DIR="$(find "$TMP_DIR" -maxdepth 2 -type d -name bin | head -n 1)"
cp "$FF_BIN_DIR/ffmpeg" "$FF_BIN_DIR/ffprobe" "$FF_BIN_DIR/ffplay" "$DIST_DIR/bin/"
chmod +x "$DIST_DIR/bin/"*

echo ""
echo "✅ Pacote portátil Linux criado em: $DIST_DIR"
echo "   Basta copiar esta pasta para qualquer PC Linux e executar ./audiosync-mux (sem instalar nada!)."
