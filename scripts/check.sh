#!/usr/bin/env bash
# Единственный источник правды: «готово» = этот скрипт зелёный.
# Запуск: ./scripts/check.sh
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

# В неинтерактивном shell ~/.cargo/bin может отсутствовать в PATH.
if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi

fail=0
step() { printf '\n\033[1m== %s\033[0m\n' "$1"; }
ok()   { printf '\033[32mok\033[0m  %s\n' "$1"; }
bad()  { printf '\033[31mFAIL\033[0m %s\n' "$1"; fail=1; }

if [ ! -f Cargo.toml ]; then
  echo "Кода ещё нет (нет Cargo.toml) — проверять нечего."
  exit 0
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo не найден. Поставить Rust: https://rustup.rs"
  exit 1
fi

step "format"
if cargo fmt --all -- --check; then ok "cargo fmt"; else bad "cargo fmt (запусти: cargo fmt --all)"; fi

step "clippy"
if cargo clippy --all-targets --all-features -- -D warnings; then ok "clippy"; else bad "clippy"; fi

step "tests"
if cargo test --all-features; then ok "tests"; else bad "tests"; fi

step "build"
if cargo build; then ok "build"; else bad "build"; fi

if [ "$fail" -ne 0 ]; then
  printf '\n\033[31mПРОВЕРКА НЕ ПРОЙДЕНА\033[0m\n'
  exit 1
fi

printf '\n\033[32mВСЁ ЗЕЛЁНОЕ\033[0m\n'
echo "Для UI-изменений: запусти приложение и положи скриншот в docs/shots/."
