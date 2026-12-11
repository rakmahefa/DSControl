#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MODE=""
ACTION="install"

usage() {
    cat <<'EOF'
Usage: ./script_install.sh [OPTIONS]

Install or uninstall dscontrol without pacman.

OPTIONS:
  --user        Install for current user (~/.local/bin, ~/.config) [default if non-root]
  --system      Install system-wide (/usr/local/bin, /etc/dscontrol, /etc/udev/rules.d) [default if root]
  --uninstall   Remove installed dscontrol binary, unit, and udev rule (keeps user config)
  -h, --help    Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --user) MODE="user" ;;
        --system) MODE="system" ;;
        --uninstall) ACTION="uninstall" ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

if [[ -z "$MODE" ]]; then
    if [[ "${EUID}" -eq 0 ]]; then
        MODE="system"
    else
        MODE="user"
    fi
fi

install_user() {
    local bin_dir="${HOME}/.local/bin"
    local cfg_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/dscontrol"
    local unit_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"

    echo "[*] Building dscontrol (release)..."
    cargo build --release --manifest-path "${SCRIPT_DIR}/Cargo.toml"

    install -Dm755 "${SCRIPT_DIR}/target/release/dscontrol" "${bin_dir}/dscontrol"
    mkdir -p "${cfg_dir}" "${unit_dir}"

    if [[ ! -f "${cfg_dir}/config.conf" ]]; then
        install -m644 "${SCRIPT_DIR}/contrib/config.example.conf" "${cfg_dir}/config.conf"
        echo "[+] Installed default config: ${cfg_dir}/config.conf"
    else
        echo "[=] Keeping existing config: ${cfg_dir}/config.conf"
    fi

    sed "s|^ExecStart=.*|ExecStart=${bin_dir}/dscontrol|" \
        "${SCRIPT_DIR}/contrib/dscontrol.service" > "${unit_dir}/dscontrol.service"
    chmod 644 "${unit_dir}/dscontrol.service"

    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user daemon-reload || true
        systemctl --user enable --now dscontrol.service || true
    fi

    echo "[+] User installation complete (${bin_dir}/dscontrol)."
    if [[ ! -f /etc/udev/rules.d/99-dscontrol.rules && ! -f /usr/lib/udev/rules.d/99-dscontrol.rules ]]; then
        echo ""
        echo "[!] Optional (recommended) sysfs LED permission rule:"
        echo "    sudo install -Dm644 \"${SCRIPT_DIR}/contrib/99-dscontrol.rules\" /etc/udev/rules.d/99-dscontrol.rules"
        echo "    sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=leds"
    fi
}

install_system() {
    if [[ "${EUID}" -ne 0 ]]; then
        echo "Error: --system requires root privileges (run with sudo)." >&2
        exit 1
    fi

    local build_user="${SUDO_USER:-}"
    echo "[*] Building dscontrol (release)..."
    if [[ -n "${build_user}" ]]; then
        su - "${build_user}" -c "cargo build --release --manifest-path \"${SCRIPT_DIR}/Cargo.toml\""
    else
        cargo build --release --manifest-path "${SCRIPT_DIR}/Cargo.toml"
    fi

    install -Dm755 "${SCRIPT_DIR}/target/release/dscontrol" /usr/local/bin/dscontrol
    install -Dm644 "${SCRIPT_DIR}/contrib/99-dscontrol.rules" /etc/udev/rules.d/99-dscontrol.rules

    mkdir -p /etc/dscontrol /etc/systemd/user
    if [[ ! -f /etc/dscontrol/config.conf ]]; then
        install -m644 "${SCRIPT_DIR}/contrib/config.example.conf" /etc/dscontrol/config.conf
        echo "[+] Installed system config: /etc/dscontrol/config.conf"
    else
        echo "[=] Keeping existing config: /etc/dscontrol/config.conf"
    fi

    sed "s|^ExecStart=.*|ExecStart=/usr/local/bin/dscontrol|" \
        "${SCRIPT_DIR}/contrib/dscontrol.service" > /etc/systemd/user/dscontrol.service
    chmod 644 /etc/systemd/user/dscontrol.service

    if command -v udevadm >/dev/null 2>&1; then
        udevadm control --reload-rules || true
        udevadm trigger --subsystem-match=leds || true
    fi

    echo "[+] System installation complete (/usr/local/bin/dscontrol)."
    echo "    Enable for your user with: systemctl --user enable --now dscontrol.service"
}

uninstall_user() {
    local bin_dir="${HOME}/.local/bin"
    local unit_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user disable --now dscontrol.service 2>/dev/null || true
    fi
    rm -f "${bin_dir}/dscontrol" "${unit_dir}/dscontrol.service"
    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user daemon-reload 2>/dev/null || true
    fi
    echo "[+] Removed user binary and systemd unit (config kept in ~/.config/dscontrol/config.conf)."
}

uninstall_system() {
    if [[ "${EUID}" -ne 0 ]]; then
        echo "Error: --system --uninstall requires root privileges (run with sudo)." >&2
        exit 1
    fi
    rm -f /usr/local/bin/dscontrol /etc/udev/rules.d/99-dscontrol.rules /etc/systemd/user/dscontrol.service
    if command -v udevadm >/dev/null 2>&1; then
        udevadm control --reload-rules || true
    fi
    echo "[+] Removed system binary, udev rule, and systemd user unit (config kept in /etc/dscontrol/config.conf)."
}

case "${ACTION}:${MODE}" in
    install:user) install_user ;;
    install:system) install_system ;;
    uninstall:user) uninstall_user ;;
    uninstall:system) uninstall_system ;;
esac
