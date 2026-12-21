#!/usr/bin/env bash
# Sets up a Teambrew team server on this Linux machine from a git checkout
# (docs/OFFICE-SERVER.md). Safe to run again: it rebuilds, keeps the data,
# keeps the data and keys (the server may be running), and prints how to get
# a new admin key if it still has no owner.
#
#   git clone https://github.com/Dhiva-Labs/teambrew && cd crewline
#   ./scripts/install-server.sh                  # office mode: reached by IP, Teambrew's own TLS
#   ./scripts/install-server.sh --ip 192.168.1.20 --port 47300
#   ./scripts/install-server.sh --domain https://plan.example.com   # behind Caddy/nginx with a real name
#   ./scripts/install-server.sh --systemd        # also prepare an always-on service (prints the sudo steps)
#   ./scripts/install-server.sh --dry-run        # show what it would do, change nothing
#
# Options:
#   --ip ADDR         the private address teammates use (default: detected)
#   --port N          the HTTPS port (default 47300, then 47301..47309)
#   --data-dir DIR    where the server keeps its data (default ~/.local/share/teambrew-server)
#   --bin-dir DIR     where the teambrew binary goes (default ~/.local/bin)
#   --binary FILE     use this teambrew binary instead of building one
#   --domain URL      domain mode: the public https address (a proxy in front)
#   --systemd         write a systemd unit and print the commands to install it
#   --start           start the server in this terminal when done (Ctrl+C stops it)
#   --dry-run         print each step instead of running it
#
# It never runs sudo and never touches a firewall: the steps that need root
# are printed for you to run.
set -euo pipefail

cd "$(dirname "$0")/.."
repo=$(pwd)

ip=""
port=""
data_dir="${TEAMBREW_DATA_DIR:-$HOME/.local/share/teambrew-server}"
bin_dir="$HOME/.local/bin"
binary=""
domain=""
systemd=0
start=0
dry=0

while [ $# -gt 0 ]; do
  case "$1" in
    --ip) ip=$2; shift 2 ;;
    --port) port=$2; shift 2 ;;
    --data-dir) data_dir=$2; shift 2 ;;
    --bin-dir) bin_dir=$2; shift 2 ;;
    --binary) binary=$2; shift 2 ;;
    --domain) domain=$2; shift 2 ;;
    --systemd) systemd=1; shift ;;
    --start) start=1; shift ;;
    --dry-run) dry=1; shift ;;
    -h|--help) sed -n '2,27p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "install-server.sh: unknown option $1 (try --help)" >&2; exit 2 ;;
  esac
done

step() { printf '\n==> %s\n' "$*"; }
run() {
  if [ "$dry" = 1 ]; then
    printf '    [dry-run] %s\n' "$*"
  else
    "$@"
  fi
}
need() { command -v "$1" >/dev/null 2>&1; }

if [ "$(uname -s)" != Linux ]; then
  echo "install-server.sh: the Teambrew server runs on Linux. Desktop apps for Windows and Linux, and any browser, connect to it." >&2
  exit 2
fi

export PATH="$HOME/.cargo/bin:$PATH"
teambrew="$bin_dir/teambrew"

# 1. The binary.
if [ -n "$binary" ]; then
  step "Using the binary $binary"
  run mkdir -p "$bin_dir"
  run install -m 0755 "$binary" "$teambrew"
else
  step "Building Teambrew from this checkout (a few minutes the first time)"
  if ! need cargo; then
    cat >&2 <<'EOF'
Rust is not installed. Install it for your user (no sudo), then run this again:
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
EOF
    exit 1
  fi
  if ! need cc && ! need gcc; then
    echo "A C compiler is needed (for SQLite and the TLS library). Ask your admin to run: sudo apt install build-essential" >&2
    exit 1
  fi
  if [ ! -f ui/dist/index.html ]; then
    if ! need npm; then
      cat >&2 <<'EOF'
Node.js (npm) is needed once, to build the web interface. Install it for your user, for example
with nvm (https://github.com/nvm-sh/nvm), or ask your admin: sudo apt install nodejs npm
Or build elsewhere and pass --binary <file>.
EOF
      exit 1
    fi
    run npm --prefix ui ci --no-audit --no-fund
    run npm --prefix ui run build
  fi
  run cargo build --release --locked -p teambrew
  run mkdir -p "$bin_dir"
  run install -m 0755 target/release/teambrew "$teambrew"
fi
if [ "$dry" = 0 ]; then
  "$teambrew" --version
fi
case ":$PATH:" in *":$bin_dir:"*) ;; *) echo "Note: add $bin_dir to your PATH to type plain \`teambrew\`." ;; esac

# 2. The data folder and keys. Teambrew was called Crewline before
# 0.3.0-pre.2: a server made under the old name moves to the new default.
old_default="$HOME/.local/share/crewline-server"
if [ "$data_dir" = "$HOME/.local/share/teambrew-server" ] && [ ! -e "$data_dir" ] && [ -d "$old_default" ]; then
  step "Moving the Crewline server's data from $old_default to $data_dir"
  if need flock && ! flock -n "$old_default/crewline.lock" true; then
    echo "The old Crewline server is still running with $old_default. Stop it first" >&2
    echo "(sudo systemctl stop crewline-office, or Ctrl+C where it runs), then run this again." >&2
    exit 1
  fi
  run mv "$old_default" "$data_dir"
  cat <<EOF
If you installed the old always-on service, remove it (it needs root) and use --systemd for the new one:
  sudo systemctl disable --now crewline-office
  sudo rm /etc/systemd/system/crewline-office.service
EOF
fi
run mkdir -p "$data_dir"
run chmod 700 "$data_dir"
if [ -n "$domain" ]; then
  step "Domain mode: $domain (a proxy such as Caddy in front; docs/INSTALL-server.md)"
  cat <<EOF
Start it with:
  $teambrew serve --data-dir $data_dir --public-url $domain --bind 127.0.0.1:8080
It prints a one-time setup link to open in a browser. Point your proxy at 127.0.0.1:8080.
EOF
  exec_cmd=("$teambrew" serve --data-dir "$data_dir" --public-url "$domain" --bind 127.0.0.1:8080)
else
  step "Office mode: reached by IP address, with Teambrew's own certificate"
  if [ -f "$data_dir/crewline.db" ] && [ -f "$data_dir/lan/ca.cert.pem" ]; then
    # Already set up (maybe running now): keep its address, keys and admin key.
    echo "This office server already exists in $data_dir; its keys are kept."
    if [ "$dry" = 0 ]; then "$teambrew" tls show-ca --data-dir "$data_dir" | head -1; fi
    echo "No owner yet and lost the admin key? $teambrew admin-key --data-dir $data_dir"
    exec_cmd=("$teambrew" serve --data-dir "$data_dir")
  else
  args=(init --lan --data-dir "$data_dir")
  [ -n "$ip" ] && args+=(--ip "$ip")
  [ -n "$port" ] && args+=(--port "$port")
  if [ "$dry" = 1 ]; then
    printf '    [dry-run] %s %s\n' "$teambrew" "${args[*]}"
  else
    "$teambrew" "${args[@]}"
  fi
  exec_cmd=("$teambrew" serve --data-dir "$data_dir")
  fi
fi

# 3. Always on (optional).
if [ "$systemd" = 1 ]; then
  step "An always-on service (systemd)"
  unit="$data_dir/teambrew-office.service"
  if [ "$dry" = 1 ]; then
    printf '    [dry-run] write %s from packaging/systemd/teambrew-office.service\n' "$unit"
  else
    sed -e "s#@USER@#$(id -un)#g" -e "s#@GROUP@#$(id -gn)#g" -e "s#@BIN@#$teambrew#g" -e "s#@DATA@#$data_dir#g" \
      "$repo/packaging/systemd/teambrew-office.service" > "$unit"
    if [ -n "$domain" ]; then
      sed -i "s#^ExecStart=.*#ExecStart=$teambrew serve --data-dir $data_dir --public-url $domain --bind 127.0.0.1:8080#" "$unit"
    fi
  fi
  cat <<EOF
Run these yourself (they need root):
  sudo cp $unit /etc/systemd/system/teambrew-office.service
  sudo systemctl daemon-reload
  sudo systemctl enable --now teambrew-office
  journalctl -u teambrew-office -f        # its log: the admin key line is there if it made a new one
EOF
fi

# 4. What only you can do.
step "Before your team connects"
if [ -z "$domain" ]; then
  p=${port:-47300}
  cat <<EOF
- Open the port in this machine's firewall, for your office network only, for example:
    sudo ufw allow from 192.168.0.0/16 to any port $p proto tcp
    (firewalld: sudo firewall-cmd --permanent --add-rich-rule='rule family=ipv4 source address=192.168.0.0/16 port port=$p protocol=tcp accept' && sudo firewall-cmd --reload)
- Reserve this machine's address in your router (a DHCP reservation), so it never changes.
- In the Teambrew desktop app: first screen "I set up an office server" (or Join a team, then
  "I'm setting up this server"), and paste the setup string printed above.
EOF
fi
if [ "$systemd" = 0 ]; then
  echo "- Start the server: ${exec_cmd[*]}"
  echo "  (always on: run this script again with --systemd)"
fi

if [ "$start" = 1 ] && [ "$dry" = 0 ]; then
  step "Starting the server (Ctrl+C stops it)"
  exec "${exec_cmd[@]}"
fi
