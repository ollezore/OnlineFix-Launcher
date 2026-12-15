#!/usr/bin/env bash
# OnlineFix-Launcher — сборка пакета .pacman для Arch Linux, Manjaro, CachyOS, EndeavourOS и т.п.
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Использование:
#   bash packaging/arch/build-pacman.sh [--nodeps]
#   npm run build:pacman
#
# Результат: ./dist/OnlineFix-Launcher_<version>_<arch>.pacman
# Установка: sudo pacman -U ./dist/OnlineFix-Launcher_*.pacman
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT_DIR="${OUT_DIR:-$ROOT/dist}"

if ! command -v makepkg >/dev/null 2>&1; then
  echo "Ошибка: makepkg не найден. Этот скрипт предназначен для Arch Linux и производных дистрибутивов." >&2
  exit 1
fi

if [ "$(id -u)" -eq 0 ]; then
  echo "Ошибка: makepkg нельзя запускать от root. Запустите скрипт от обычного пользователя." >&2
  exit 1
fi

VERSION="$(node -p "require('$ROOT/package.json').version")"
ARCH="$(uname -m)"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/onlinefix-pacman.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

cp "$ROOT/packaging/arch/PKGBUILD" "$WORK_DIR/PKGBUILD"
sed -i "s/^pkgver=.*/pkgver=${VERSION}/" "$WORK_DIR/PKGBUILD"

(
  cd "$WORK_DIR"
  PKG_SRC_ROOT="$ROOT" PKGEXT='.pkg.tar.zst' makepkg -f --noconfirm "$@"
)

BUILT_PKG="$(find "$WORK_DIR" -maxdepth 1 -type f -name "onlinefix-launcher-*.pkg.tar.zst" ! -name "*-debug-*" | head -n 1)"
if [ -z "$BUILT_PKG" ] || [ ! -f "$BUILT_PKG" ]; then
  echo "Ошибка: собранный пакет .pkg.tar.zst не найден в $WORK_DIR" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
OUT_FILE="$OUT_DIR/OnlineFix-Launcher_${VERSION}_${ARCH}.pacman"
cp -f "$BUILT_PKG" "$OUT_FILE"

echo "Готово: $OUT_FILE"
echo "Установка: sudo pacman -U \"$OUT_FILE\""
