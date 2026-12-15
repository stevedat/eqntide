#!/usr/bin/env bash
# ==============================================================================
# EqnTide macOS Setup & NidoOffice Integration Helper
# - Default tested Office workflow: NidoOffice (OMML & Modern MathType EMF/PNG)
# - Links eqntide-cli into ~/.local/bin (and /usr/local/bin when writable)
# - Optionally installs/removes the per-user LaunchAgent for the local bridge
# ==============================================================================

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_ROOT=""
RESOURCES_DIR=""
CLI_BIN=""

if [[ -f "${SCRIPT_DIR}/../../MacOS/eqntide-cli" ]]; then
  RESOURCES_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
  APP_ROOT="$(cd "${SCRIPT_DIR}/../../.." && pwd)"
  CLI_BIN="${APP_ROOT}/Contents/MacOS/eqntide-cli"
elif [[ -f "${SCRIPT_DIR}/../../Cargo.toml" ]]; then
  RESOURCES_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"
  CLI_BIN="$(command -v eqntide-cli || true)"
fi

ACTION="install"
INSTALL_BRIDGE="yes"
INSTALL_WPS="no"

for arg in "$@"; do
  case "${arg}" in
    --uninstall|uninstall) ACTION="uninstall" ;;
    --no-bridge) INSTALL_BRIDGE="no" ;;
    --wps) INSTALL_WPS="yes" ;;
    -h|--help)
      echo "Usage: $0 [--no-bridge] [--wps] [--uninstall]"
      exit 0
      ;;
    *)
      echo "Unknown option: ${arg}" >&2
      echo "Usage: $0 [--no-bridge] [--wps] [--uninstall]" >&2
      exit 2
      ;;
  esac
done

PLIST_LABEL="io.eqntide.bridge"
PLIST_PATH="${HOME}/Library/LaunchAgents/${PLIST_LABEL}.plist"
LOG_DIR="${HOME}/Library/Logs/EqnTide"
LOCAL_BIN="${HOME}/.local/bin"

if [[ "${ACTION}" == "uninstall" ]]; then
  if [[ -f "${PLIST_PATH}" ]]; then
    launchctl bootout "gui/$(id -u)" "${PLIST_PATH}" >/dev/null 2>&1 || true
    rm -f "${PLIST_PATH}"
    echo "[OK] Removed LaunchAgent ${PLIST_PATH}"
  fi
  for link in "${LOCAL_BIN}/eqntide-cli" "/usr/local/bin/eqntide-cli"; do
    if [[ -L "${link}" ]]; then
      target="$(readlink "${link}" || true)"
      if [[ "${target}" == *"EqnTide.app"* || "${target}" == *"eqntide-cli"* ]]; then
        rm -f "${link}" 2>/dev/null || true
        echo "[OK] Removed symlink ${link}"
      fi
    fi
  done
  if [[ "${INSTALL_WPS}" == "yes" && -f "${SCRIPT_DIR}/install-addin.sh" ]]; then
    bash "${SCRIPT_DIR}/install-addin.sh" --uninstall || true
  fi
  echo "EqnTide macOS uninstall completed."
  exit 0
fi

echo "=========================================================="
echo " EqnTide macOS Setup (Default & Tested with NidoOffice)"
echo "=========================================================="

# 1. Detect NidoOffice (default macOS Office suite)
if [[ -d "/Applications/NidoOffice.app" ]] || command -v nidooffice >/dev/null 2>&1; then
  echo "[OK] NidoOffice detected (default tested suite)."
  echo "     Recommended mode: NidoOffice Smart (--profile nidooffice) — editable OMML + crisp complex MathType + \$...\$ LaTeX parsing."
  echo "     Built-in MCP server: eqntide-cli --mcp (pair with: nidooffice mcp)."
  echo "     Note: Keep --omml-fallback disabled when opening .docx files in NidoOffice."
else
  echo "[INFO] NidoOffice not found at /Applications/NidoOffice.app."
  echo "       EqnTide .docx outputs remain fully compatible with NidoOffice, Word, and WPS."
fi

# 2. Link eqntide-cli into PATH
if [[ -n "${CLI_BIN}" && -x "${CLI_BIN}" ]]; then
  mkdir -p "${LOCAL_BIN}"
  ln -sf "${CLI_BIN}" "${LOCAL_BIN}/eqntide-cli"
  echo "[OK] Linked CLI: ${LOCAL_BIN}/eqntide-cli -> ${CLI_BIN}"
  if [[ -d "/usr/local/bin" && -w "/usr/local/bin" ]]; then
    ln -sf "${CLI_BIN}" "/usr/local/bin/eqntide-cli"
    echo "[OK] Linked CLI: /usr/local/bin/eqntide-cli -> ${CLI_BIN}"
  fi
else
  echo "[WARN] Could not locate executable eqntide-cli binary; skipped CLI symlink."
fi

# 3. Configure per-user LaunchAgent for local HTTP bridge (127.0.0.1:17890)
if [[ "${INSTALL_BRIDGE}" == "yes" && -n "${CLI_BIN}" && -x "${CLI_BIN}" ]]; then
  mkdir -p "${HOME}/Library/LaunchAgents" "${LOG_DIR}"
  cat > "${PLIST_PATH}" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${PLIST_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${CLI_BIN}</string>
    <string>--server</string>
    <string>--host</string>
    <string>127.0.0.1</string>
    <string>--port</string>
    <string>17890</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ThrottleInterval</key>
  <integer>10</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/bridge.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/bridge.err.log</string>
</dict>
</plist>
EOF
  launchctl bootout "gui/$(id -u)" "${PLIST_PATH}" >/dev/null 2>&1 || true
  if launchctl bootstrap "gui/$(id -u)" "${PLIST_PATH}" >/dev/null 2>&1; then
    echo "[OK] Installed & started LaunchAgent: ${PLIST_PATH}"
  else
    echo "[WARN] Wrote LaunchAgent ${PLIST_PATH}, but launchctl bootstrap requires an active GUI session."
  fi
fi

# 4. Optional WPS Office add-ins
if [[ "${INSTALL_WPS}" == "yes" && -f "${SCRIPT_DIR}/install-addin.sh" ]]; then
  bash "${SCRIPT_DIR}/install-addin.sh"
fi

echo ""
echo "Done. Check bridge health anytime: curl -s http://127.0.0.1:17890/health"
if [[ -n "${RESOURCES_DIR}" && -f "${RESOURCES_DIR}/scripts/nidooffice_companion.py" ]]; then
  echo "NidoOffice companion suite: python3 \"${RESOURCES_DIR}/scripts/nidooffice_companion.py\" --help"
fi
