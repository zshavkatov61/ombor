#!/bin/sh
# Сборка установщика кассы для Windows на Mac. Результат в dist/:
#   Ombor Kassa_<версия>_x64-setup.exe      установщик, его же загружают в админку как обновление
#   Ombor Kassa_<версия>_x64-setup.exe.sig  подпись обновления (тоже в админку)
#   Ombor Kassa_<версия>_x64-portable.exe   та же программа без установщика, запускается сразу
# Версию поднимайте в src-tauri/tauri.conf.json и src-tauri/Cargo.toml перед сборкой.
# Ключ подписи: ~/.tauri/ombor-kassa.key. Потеряете его, и уже установленные кассы
# не примут ни одного обновления, поэтому храните копию в надёжном месте.
set -eu
cd "$(dirname "$0")"
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$PATH"
export XWIN_ARCH=x86_64
export TAURI_SIGNING_PRIVATE_KEY="${TAURI_SIGNING_PRIVATE_KEY:-$HOME/.tauri/ombor-kassa.key}"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
target=x86_64-pc-windows-msvc
npx --yes @tauri-apps/cli@2 build --runner cargo-xwin --target "$target"
mkdir -p ../dist
version=$(sed -n 's/^ *"version": *"\([^"]*\)".*/\1/p' src-tauri/tauri.conf.json | head -1)
cp "src-tauri/target/$target/release/ombor-kassa.exe" "../dist/Ombor Kassa_${version}_x64-portable.exe"
cp "src-tauri/target/$target/release/bundle/nsis/"*-setup.exe "src-tauri/target/$target/release/bundle/nsis/"*-setup.exe.sig ../dist/
ls -lh ../dist
