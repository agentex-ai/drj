#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="${HOME}/.drj/bin"
CACHE_DIR="${BIN_DIR}/.cache"
mkdir -p "$BIN_DIR" "$CACHE_DIR"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"

echo "DRJ local browser bin dir: ${BIN_DIR}"
echo "Fallback ladder: obscura -> chromium -> built-in http_browser -> Chrome Relay"

download_resumable() {
  local url="$1"
  local out="$2"

  if command -v aria2c >/dev/null 2>&1; then
    echo "  Using aria2c (4x concurrent + resume): $url"
    aria2c -x 4 -s 4 -k 1M -c --allow-overwrite=true -d "$(dirname "$out")" -o "$(basename "$out")" "$url"
    return $?
  fi

  local headers
  headers="$(curl -fsSLI --max-time 15 "$url" 2>/dev/null || true)"
  local total_bytes
  total_bytes="$(printf '%s\n' "$headers" | awk -F': ' 'tolower($1)=="content-length"{print $2}' | tr -d '\r' | tail -n1)"
  local accept_ranges
  accept_ranges="$(printf '%s\n' "$headers" | grep -i '^accept-ranges:.*bytes' || true)"

  if [ -n "$accept_ranges" ] && [ -n "$total_bytes" ] && [ "$total_bytes" -gt 4194304 ] 2>/dev/null; then
    echo "  Using 4x parallel Range download + resume ($total_bytes bytes): $url"
    local concurrency=4
    local chunk=$(( (total_bytes + concurrency - 1) / concurrency ))
    local pids=()
    for i in 0 1 2 3; do
      local start=$(( i * chunk ))
      [ "$start" -ge "$total_bytes" ] && break
      local end=$(( (i + 1) * chunk - 1 ))
      [ "$end" -ge "$total_bytes" ] && end=$(( total_bytes - 1 ))
      local part="${out}.part.${i}"
      local existing=0
      [ -f "$part" ] && existing="$(wc -c < "$part" | tr -d ' ')"
      local target=$(( end - start + 1 ))
      if [ "$existing" -lt "$target" ]; then
        local req_start=$(( start + existing ))
        (
          curl -fsSL --max-time 300 -r "${req_start}-${end}" "$url" >> "$part"
        ) &
        pids+=("$!")
      fi
    done
    for pid in "${pids[@]}"; do
      wait "$pid" || return 1
    done
    : > "${out}.merging"
    for i in 0 1 2 3; do
      [ -f "${out}.part.${i}" ] && cat "${out}.part.${i}" >> "${out}.merging"
    done
    mv -f "${out}.merging" "$out"
    rm -f "${out}.part."*
  else
    echo "  Using curl -C - resumable download: $url"
    curl -fSL -C - --max-time 300 "$url" -o "${out}.part"
    mv -f "${out}.part" "$out"
  fi
}

try_mirrors_and_extract() {
  local archive="$1"
  local dest="$2"
  shift 2
  for u in "$@"; do
    [ -z "$u" ] && continue
    echo "  Trying: $u"
    if download_resumable "$u" "$archive"; then
      mkdir -p "$dest"
      if [[ "$archive" == *.zip ]]; then
        unzip -oq "$archive" -d "$dest"
      else
        tar -xzf "$archive" -C "$dest"
      fi
      rm -f "$archive"
      return 0
    fi
    echo "  Mirror failed, trying next fallback..."
  done
  return 1
}

# 1. Obscura (GitHub -> gh-proxy -> Gitee)
if [ ! -x "${BIN_DIR}/obscura" ] && [ ! -x "${BIN_DIR}/obscura/obscura" ]; then
  echo "[1/2] Fetching Obscura (h4ckf0r0day/obscura)..."
  OBSCURA_ASSET=""
  if [ "$OS" = "linux" ] && [ "$ARCH" = "x86_64" ]; then
    OBSCURA_ASSET="obscura-linux-x86_64.tar.gz"
  elif [ "$OS" = "darwin" ] && [ "$ARCH" = "arm64" ]; then
    OBSCURA_ASSET="obscura-macos-arm64.tar.gz"
  elif [ "$OS" = "darwin" ] && [ "$ARCH" = "x86_64" ]; then
    OBSCURA_ASSET="obscura-macos-x86_64.tar.gz"
  fi

  if [ -n "$OBSCURA_ASSET" ]; then
    GH_URL="https://github.com/h4ckf0r0day/obscura/releases/latest/download/${OBSCURA_ASSET}"
    try_mirrors_and_extract \
      "${CACHE_DIR}/${OBSCURA_ASSET}" \
      "${BIN_DIR}/obscura" \
      "${DRJ_OBSCURA_MIRROR:-}" \
      "$GH_URL" \
      "https://gh-proxy.com/${GH_URL}" \
      "https://ghfast.top/${GH_URL}" \
      "https://gitee.com/mirrors/obscura/releases/latest/download/${OBSCURA_ASSET}" || echo "  Obscura download skipped."
    chmod +x "${BIN_DIR}/obscura/obscura" 2>/dev/null || true
  fi
fi

# 2. Chromium (npmmirror -> Chrome for Testing -> Gitee)
if ! command -v google-chrome >/dev/null 2>&1 && ! command -v chromium >/dev/null 2>&1 && [ ! -d "${BIN_DIR}/chrome-linux64" ]; then
  echo "[2/2] Fetching Chromium (Chrome for Testing / npmmirror fallback)..."
  CFT_PLAT=""
  if [ "$OS" = "linux" ] && [ "$ARCH" = "x86_64" ]; then
    CFT_PLAT="linux64"
  elif [ "$OS" = "darwin" ] && [ "$ARCH" = "arm64" ]; then
    CFT_PLAT="mac-arm64"
  elif [ "$OS" = "darwin" ] && [ "$ARCH" = "x86_64" ]; then
    CFT_PLAT="mac-x64"
  fi

  if [ -n "$CFT_PLAT" ]; then
    CFT_VER="$(curl -fsSL --max-time 10 https://registry.npmmirror.com/-/binary/chrome-for-testing/LATEST_RELEASE_STABLE 2>/dev/null || curl -fsSL --max-time 10 https://googlechromelabs.github.io/chrome-for-testing/LATEST_RELEASE_STABLE 2>/dev/null || true)"
    CFT_VER="$(printf '%s' "$CFT_VER" | tr -d '\r\n ')"
    if [ -n "$CFT_VER" ]; then
      try_mirrors_and_extract \
        "${CACHE_DIR}/chrome-${CFT_PLAT}.zip" \
        "$BIN_DIR" \
        "${DRJ_CHROMIUM_MIRROR:-}" \
        "https://registry.npmmirror.com/-/binary/chrome-for-testing/${CFT_VER}/${CFT_PLAT}/chrome-${CFT_PLAT}.zip" \
        "https://storage.googleapis.com/chrome-for-testing-public/${CFT_VER}/${CFT_PLAT}/chrome-${CFT_PLAT}.zip" \
        "https://gitee.com/mirrors/chromium-bin/releases/latest/download/chrome-${CFT_PLAT}.zip" || echo "  Chromium download skipped."
    fi
  fi
fi

echo "Done. You can also override paths via DRJ_OBSCURA_BIN / DRJ_CHROMIUM_BIN."
