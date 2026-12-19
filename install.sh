#!/usr/bin/env bash
# Licensed under the GNU Affero General Public License v3.0 — see LICENSE.
#
# Muxshed one-command installer for a Linux server or VPS.
#
#   curl -fsSL https://raw.githubusercontent.com/muxshed/shed/main/install.sh | sudo bash
#
# Run the same command again to update to the latest image.
#
# What it does:
#   1. Installs Docker (via get.docker.com) if it is missing
#   2. Writes /opt/muxshed/{docker-compose.yml,.env} using the prebuilt image
#      (no Rust/Node build on your server)
#   3. Optionally puts Caddy in front for automatic HTTPS when you give a domain
#      (HTTPS is required for browser guests, talkback, camera and mic)
#   4. Opens the needed ports if ufw or firewalld is active
#   5. Completes first-run setup on localhost with a random admin password, so
#      nobody else can claim the instance first, and prints your credentials
#
# Optional settings (environment variables, handy for unattended installs):
#   MUXSHED_DOMAIN   domain whose DNS points at this server; enables HTTPS
#   MUXSHED_EMAIL    email for Let's Encrypt certificate notices
#   MUXSHED_VERSION  image tag to run (default: latest), e.g. 1.9.0
#   MUXSHED_DIR      install directory (default: /opt/muxshed)
#   MUXSHED_YES=1    never prompt; use the values above or defaults
#
# Example (unattended, with HTTPS):
#   curl -fsSL https://raw.githubusercontent.com/muxshed/shed/main/install.sh \
#     | sudo MUXSHED_DOMAIN=live.example.com MUXSHED_YES=1 bash

set -euo pipefail

IMAGE="ghcr.io/muxshed/shed"
DIR="${MUXSHED_DIR:-/opt/muxshed}"
API="http://127.0.0.1:8080/api/v1"

# --- output helpers ---------------------------------------------------------

if [ -t 1 ]; then
    C_BLUE=$'\033[1;34m'; C_GREEN=$'\033[1;32m'; C_YELLOW=$'\033[1;33m'
    C_RED=$'\033[1;31m'; C_BOLD=$'\033[1m'; C_RESET=$'\033[0m'
else
    C_BLUE=""; C_GREEN=""; C_YELLOW=""; C_RED=""; C_BOLD=""; C_RESET=""
fi

info() { printf '%s==>%s %s\n' "$C_BLUE" "$C_RESET" "$*"; }
ok()   { printf '%s ok%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '%swarn%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
die()  { printf '%serror%s %s\n' "$C_RED" "$C_RESET" "$*" >&2; exit 1; }

# Prompt on the terminal even when the script itself is piped into bash.
# Usage: ask VAR "Question" "default"
ask() {
    local __var=$1 __question=$2 __default=${3:-} __answer=""
    if [ "${MUXSHED_YES:-0}" != "1" ] && (exec </dev/tty) 2>/dev/null; then
        read -r -p "$__question" __answer </dev/tty || true
    fi
    printf -v "$__var" '%s' "${__answer:-$__default}"
}

# Read KEY from an existing .env file written by a previous run.
read_env() {
    [ -f "$DIR/.env" ] || return 0
    sed -n "s/^$1=//p" "$DIR/.env" | tail -n 1
}

# Extract a string field from a flat JSON response without needing jq.
json_field() {
    sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\([^\"]*\)\".*/\1/p"
}

random_password() {
    head -c 512 /dev/urandom | LC_ALL=C tr -dc 'A-Za-z0-9' | cut -c1-24
}

# --- preflight --------------------------------------------------------------

preflight() {
    [ "$(uname -s)" = "Linux" ] || die "this installer supports Linux servers only"
    [ "$(id -u)" -eq 0 ] || die "please run as root, e.g.: curl -fsSL <url> | sudo bash"

    case "$(uname -m)" in
        x86_64 | amd64) ;;
        *) die "the published image is linux/amd64 only (this machine is $(uname -m)); see the README to build from source" ;;
    esac

    command -v curl >/dev/null 2>&1 || die "curl is required"
}

install_docker() {
    if command -v docker >/dev/null 2>&1; then
        ok "Docker found ($(docker --version | sed 's/^Docker version //'))"
    else
        info "Installing Docker (get.docker.com)..."
        curl -fsSL https://get.docker.com | sh
        ok "Docker installed"
    fi

    if command -v systemctl >/dev/null 2>&1; then
        systemctl enable --now docker >/dev/null 2>&1 || true
    fi

    docker info >/dev/null 2>&1 || die "Docker is installed but not running; start it and re-run"
    docker compose version >/dev/null 2>&1 \
        || die "the Docker Compose plugin is missing; install 'docker-compose-plugin' and re-run"
}

# --- configuration ----------------------------------------------------------

detect_public_ip() {
    local ip=""
    ip=$(curl -fsS4 --max-time 5 https://api.ipify.org 2>/dev/null || true)
    if ! printf '%s' "$ip" | grep -Eq '^[0-9]+(\.[0-9]+){3}$'; then
        ip=$(hostname -I 2>/dev/null | awk '{print $1}')
    fi
    printf '%s' "${ip:-YOUR_SERVER_IP}"
}

configure() {
    EXISTING=0
    if [ -f "$DIR/.env" ]; then EXISTING=1; fi

    # Environment overrides win, then values from a previous run, then defaults.
    VERSION="${MUXSHED_VERSION:-$(read_env MUXSHED_VERSION)}"
    VERSION="${VERSION:-latest}"
    DOMAIN="${MUXSHED_DOMAIN-$(read_env MUXSHED_DOMAIN)}"
    EMAIL="${MUXSHED_EMAIL-$(read_env MUXSHED_EMAIL)}"

    PUBLIC_IP=$(detect_public_ip)

    if [ "$EXISTING" -eq 0 ] && [ -z "${MUXSHED_DOMAIN+x}" ]; then
        echo
        printf '%sOptional: a domain enables HTTPS%s (needed for browser guests, talkback,\n' "$C_BOLD" "$C_RESET"
        echo "camera and mic). Point its DNS A record at $PUBLIC_IP first."
        ask DOMAIN "Domain (leave empty to use http://$PUBLIC_IP:8080): " ""
        if [ -n "$DOMAIN" ] && [ -z "${MUXSHED_EMAIL+x}" ]; then
            ask EMAIL "Email for Let's Encrypt notices (optional): " ""
        fi
    fi

    DOMAIN=$(printf '%s' "$DOMAIN" | tr -d '[:space:]' | sed -E 's#^https?://##; s#/.*$##')
    EMAIL=$(printf '%s' "$EMAIL" | tr -d '[:space:]')

    if [ -n "$DOMAIN" ]; then
        printf '%s' "$DOMAIN" | grep -Eq '^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?\.[A-Za-z]{2,}$' \
            || die "'$DOMAIN' does not look like a valid domain"
        check_dns
    fi
}

check_dns() {
    local resolved=""
    resolved=$(getent ahostsv4 "$DOMAIN" 2>/dev/null | awk '{print $1; exit}' || true)
    if [ -z "$resolved" ]; then
        warn "$DOMAIN does not resolve yet. HTTPS will start working once its A record points at $PUBLIC_IP."
    elif [ "$resolved" != "$PUBLIC_IP" ]; then
        warn "$DOMAIN resolves to $resolved, but this server looks like $PUBLIC_IP. Check the DNS record if HTTPS fails."
    else
        ok "$DOMAIN points at this server"
    fi
}

container_running() {
    local names
    names=$(docker ps --format '{{.Names}}' 2>/dev/null || true)
    printf '%s\n' "$names" | grep -qx "$1"
}

port_in_use() {
    # $1 = tcp|udp, $2 = port
    command -v ss >/dev/null 2>&1 || return 1
    if [ "$1" = "tcp" ]; then
        [ -n "$(ss -Hltn "sport = :$2" 2>/dev/null)" ]
    else
        [ -n "$(ss -Hlun "sport = :$2" 2>/dev/null)" ]
    fi
}

check_ports() {
    # Our own containers hold these ports on an update, so only check when
    # Muxshed is not already running.
    if container_running muxshed; then
        return 0
    fi
    local busy=()
    if port_in_use tcp 8080; then busy+=("8080/tcp"); fi
    if port_in_use tcp 1935; then busy+=("1935/tcp (RTMP)"); fi
    if [ -n "$DOMAIN" ] && ! container_running muxshed-caddy; then
        if port_in_use tcp 80; then busy+=("80/tcp"); fi
        if port_in_use tcp 443; then busy+=("443/tcp"); fi
    fi
    if [ "${#busy[@]}" -gt 0 ]; then
        die "these ports are already in use by another service: ${busy[*]}. Stop it (or use a fresh server) and re-run."
    fi
}

write_files() {
    info "Writing configuration to $DIR"
    mkdir -p "$DIR/config" "$DIR/data"

    local listen="0.0.0.0:8080" profiles=""
    if [ -n "$DOMAIN" ]; then
        # Behind Caddy, keep the plain-HTTP port off the public internet.
        listen="127.0.0.1:8080"
        profiles="https"
    fi

    cat >"$DIR/.env" <<EOF
# Muxshed settings, written by install.sh. Edit, then run: docker compose up -d
MUXSHED_VERSION=$VERSION
MUXSHED_DOMAIN=$DOMAIN
MUXSHED_EMAIL=$EMAIL
MUXSHED_LISTEN_ADDR=$listen
COMPOSE_PROFILES=$profiles
EOF

    cat >"$DIR/docker-compose.yml" <<'EOF'
# Licensed under the GNU Affero General Public License v3.0 — see LICENSE.
# Written by the Muxshed installer (install.sh). Settings live in .env.
name: muxshed

services:
  muxshed:
    image: ghcr.io/muxshed/shed:${MUXSHED_VERSION:-latest}
    container_name: muxshed
    restart: unless-stopped
    # Host networking lets WebRTC (guests, WHIP) advertise the server's real
    # address and UDP ports, and exposes RTMP (1935) and SRT (9000-9099/udp).
    network_mode: host
    environment:
      MUXSHED_LISTEN_ADDR: ${MUXSHED_LISTEN_ADDR:-0.0.0.0:8080}
      MUXSHED_DB_PATH: /config/muxshed.db
      MUXSHED_DATA_DIR: /data
      MUXSHED_LOG_LEVEL: info
    volumes:
      - ./config:/config
      - ./data:/data

  # Automatic HTTPS. Enabled by COMPOSE_PROFILES=https in .env when a domain is set.
  caddy:
    image: caddy:2
    container_name: muxshed-caddy
    profiles: ["https"]
    restart: unless-stopped
    network_mode: host
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - ./caddy/data:/data
      - ./caddy/config:/config
EOF

    if [ -n "$DOMAIN" ]; then
        mkdir -p "$DIR/caddy/data" "$DIR/caddy/config"
        {
            if [ -n "$EMAIL" ]; then
                printf '{\n\temail %s\n}\n\n' "$EMAIL"
            fi
            printf '%s {\n\treverse_proxy 127.0.0.1:8080\n}\n' "$DOMAIN"
        } >"$DIR/Caddyfile"
    fi
}

# --- firewall ---------------------------------------------------------------

configure_firewall() {
    # WebRTC peers bind to the kernel's ephemeral UDP range.
    local eph_lo=32768 eph_hi=60999
    if [ -r /proc/sys/net/ipv4/ip_local_port_range ]; then
        read -r eph_lo eph_hi </proc/sys/net/ipv4/ip_local_port_range || true
    fi

    local tcp_ports=(1935)
    if [ -n "$DOMAIN" ]; then tcp_ports+=(80 443); else tcp_ports+=(8080); fi

    local ufw_status=""
    if command -v ufw >/dev/null 2>&1; then ufw_status=$(ufw status 2>/dev/null || true); fi

    if [[ "$ufw_status" == *"Status: active"* ]]; then
        info "Opening ports in ufw"
        local p
        for p in "${tcp_ports[@]}"; do ufw allow "$p/tcp" >/dev/null; done
        ufw allow 9000:9099/udp >/dev/null
        ufw allow "$eph_lo:$eph_hi/udp" >/dev/null
        if [ -n "$DOMAIN" ]; then ufw allow 443/udp >/dev/null; fi
        ok "ufw updated"
    elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
        info "Opening ports in firewalld"
        local p
        for p in "${tcp_ports[@]}"; do firewall-cmd --permanent --add-port="$p/tcp" >/dev/null; done
        firewall-cmd --permanent --add-port=9000-9099/udp >/dev/null
        firewall-cmd --permanent --add-port="$eph_lo-$eph_hi/udp" >/dev/null
        if [ -n "$DOMAIN" ]; then firewall-cmd --permanent --add-port=443/udp >/dev/null; fi
        firewall-cmd --reload >/dev/null
        ok "firewalld updated"
    fi

    FIREWALL_NOTE="TCP ${tcp_ports[*]}, UDP 9000-9099 (SRT) and UDP $eph_lo-$eph_hi (WebRTC)"
}

# --- start ------------------------------------------------------------------

start_stack() {
    cd "$DIR"
    info "Pulling images ($IMAGE:$VERSION)..."
    docker compose pull
    if [ -z "$DOMAIN" ]; then
        # Switched from a domain back to plain HTTP: stop the old proxy.
        docker rm -f muxshed-caddy >/dev/null 2>&1 || true
    fi
    info "Starting Muxshed..."
    docker compose up -d --remove-orphans

    local _
    for _ in $(seq 1 90); do
        if curl -fsS --max-time 2 "$API/setup/status" >/dev/null 2>&1; then
            ok "Muxshed is up"
            return 0
        fi
        sleep 1
    done
    docker compose logs --tail 50 muxshed >&2 || true
    die "Muxshed did not become ready within 90s (logs above). Try: cd $DIR && docker compose logs -f"
}

# Complete the first-run setup ourselves so the instance can't be claimed by
# whoever opens the URL first, and replace the default admin/admin password.
first_run_setup() {
    CREDENTIALS_WRITTEN=0
    local status
    status=$(curl -fsS "$API/setup/status" 2>/dev/null || true)
    if [[ "$status" != *'"needs_setup":true'* ]]; then
        return 0
    fi

    info "Completing first-run setup"
    local init api_key login token password
    init=$(curl -fsS -X POST -H 'Content-Type: application/json' \
        -d '{"instance_name":"Muxshed"}' "$API/setup/init") || {
        warn "automatic setup failed; open the web UI to finish setup and change the default password (admin/admin) right away"
        return 0
    }
    api_key=$(printf '%s' "$init" | json_field api_key)

    password=$(random_password)
    login=$(curl -fsS -X POST -H 'Content-Type: application/json' \
        -d '{"username":"admin","password":"admin"}' "$API/auth/login") || login=""
    token=$(printf '%s' "$login" | json_field token)

    if [ -z "$token" ] || ! curl -fsS -X POST -H 'Content-Type: application/json' \
        -H "Authorization: Bearer $token" \
        -d "{\"current_password\":\"admin\",\"new_password\":\"$password\"}" \
        "$API/auth/change-password" >/dev/null; then
        warn "could not change the default password; log in with admin/admin and change it right away"
        password="admin"
    fi

    # Restrict permissions before any secret is written to the file.
    local creds="$DIR/credentials.txt"
    rm -f "$creds"
    : >"$creds"
    chmod 600 "$creds"
    cat >>"$creds" <<EOF
Muxshed admin credentials (created $(date -u +%Y-%m-%dT%H:%M:%SZ))
Username: admin
Password: $password
API key:  $api_key
EOF
    ADMIN_PASSWORD=$password
    ADMIN_API_KEY=$api_key
    CREDENTIALS_WRITTEN=1
}

summary() {
    local url host
    if [ -n "$DOMAIN" ]; then
        url="https://$DOMAIN"; host="$DOMAIN"
    else
        url="http://$PUBLIC_IP:8080"; host="$PUBLIC_IP"
    fi

    echo
    printf '%s Muxshed is running%s\n\n' "$C_GREEN" "$C_RESET"
    printf '  Web UI:      %s%s%s\n' "$C_BOLD" "$url" "$C_RESET"
    printf '  RTMP ingest: rtmp://%s:1935  (stream keys are shown per source)\n' "$host"
    printf '  SRT ingest:  srt://%s:9000-9099  (one port per SRT source)\n' "$host"
    echo
    if [ "$CREDENTIALS_WRITTEN" -eq 1 ]; then
        printf '  Username:    admin\n'
        printf '  Password:    %s\n' "$ADMIN_PASSWORD"
        printf '  API key:     %s\n' "$ADMIN_API_KEY"
        printf '  Saved to:    %s/credentials.txt (root only)\n\n' "$DIR"
    elif [ -f "$DIR/credentials.txt" ]; then
        printf '  Credentials from the first install: %s/credentials.txt\n\n' "$DIR"
    fi
    printf '  Files:       %s (config/ = database, data/ = media; back these up)\n' "$DIR"
    printf '  Logs:        cd %s && docker compose logs -f\n' "$DIR"
    printf '  Update:      re-run this installer\n'
    printf '  Uninstall:   cd %s && docker compose down, then delete %s\n' "$DIR" "$DIR"
    echo
    printf '  If your provider has a cloud firewall, allow: %s.\n' "$FIREWALL_NOTE"
    if [ -z "$DOMAIN" ]; then
        printf '  %sTip:%s browser guests and talkback need HTTPS. Re-run with\n' "$C_YELLOW" "$C_RESET"
        printf '  MUXSHED_DOMAIN=your.domain to enable it.\n'
    fi
    echo
}

main() {
    preflight
    install_docker
    configure
    check_ports
    write_files
    configure_firewall
    start_stack
    first_run_setup
    summary
}

main "$@"
