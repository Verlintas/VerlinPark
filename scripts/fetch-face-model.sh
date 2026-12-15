#!/usr/bin/env bash
# Fetch a local ArcFace-family face-embedding CoreML model for CUSTOS Presence.
#
# The model is downloaded from the HuggingFace mirror hf-mirror.com (a prebuilt
# CoreML conversion of ONNX Model Zoo's arcfaceresnet100-8, Apache-2.0), then
# compiled with Xcode's coremlcompiler and installed under:
#
#   ~/Library/Application Support/VerlinPark/models/FaceEmbedding.mlmodelc
#
# CUSTOS Presence loads it from the app bundle if present, otherwise from
# <data_dir>/models or that Application Support path. Without the model, face
# recognition is reported unavailable and only Touch ID unlock works.
#
# Usage: scripts/fetch-face-model.sh [int8|fp16]
set -euo pipefail

VARIANT="${1:-int8}"
DEST="$HOME/Library/Application Support/VerlinPark/models"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/vp-face-model.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

case "$VARIANT" in
  int8) FILE="FaceEmbeddingANEInt8.mlpackage.tar.gz" ;;
  fp16) FILE="FaceEmbedding.mlpackage.tar.gz" ;;
  *) echo "unknown variant: $VARIANT (use int8 or fp16)" >&2; exit 2 ;;
esac

URL="https://hf-mirror.com/RuiSumida/ArcFace-R100-CoreML/resolve/main/$FILE"

echo "downloading $VARIANT model from hf-mirror…"
if command -v aria2c >/dev/null 2>&1; then
  aria2c -x4 -s4 --user-agent="Mozilla/5.0" --file-allocation=none \
    -d "$TMP" -o model.tar.gz "$URL"
else
  curl -fL --retry 3 -A "Mozilla/5.0" -o "$TMP/model.tar.gz" "$URL"
fi

echo "extracting…"
tar xzf "$TMP/model.tar.gz" -C "$TMP"
PKG="$TMP/FaceEmbedding.mlpackage"
[ -d "$PKG" ] || { echo "FaceEmbedding.mlpackage not found in archive" >&2; exit 1; }

echo "compiling…"
xcrun coremlcompiler compile "$PKG" "$TMP"

mkdir -p "$DEST"
rm -rf "$DEST/FaceEmbedding.mlmodelc"
cp -R "$TMP/FaceEmbedding.mlmodelc" "$DEST/"

echo "installed: $DEST/FaceEmbedding.mlmodelc"
echo "restart VerlinPark (or reopen CUSTOS Presence) to load it."
