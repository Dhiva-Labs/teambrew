#!/usr/bin/env bash
# M0 "Done" item 4: another OS user can't use a running Crewline or see its
# launch secret. Run it from the account that runs Crewline; it uses sudo to
# act as the other user.
#
#   scripts/second-user-check.sh [other-user]    (default: crewtest)
#
# Opens Crewline first if it isn't running. Exits 0 only if the other user
# gets 401 and sees no 64-hex string in any Crewline process's arguments.
set -euo pipefail

user=${1:-crewtest}
dir=${XDG_DATA_HOME:-$HOME/.local/share}/crewline

if [ ! -f "$dir/serve.json" ]; then
  echo "Crewline isn't running under $(id -un); opening it."
  setsid -f crewline-desktop >/dev/null 2>&1 </dev/null
  for _ in $(seq 1 60); do
    [ -f "$dir/serve.json" ] && break
    sleep 0.5
  done
fi
port=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["port"])' "$dir/serve.json")

code=$(sudo -u "$user" curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/api/state")
echo "$user calling 127.0.0.1:$port/api/state: HTTP $code (want 401)"

# Only Crewline's own processes: other software, such as Docker's
# containerd-shim, has 64-hex ids in its arguments.
if sudo -u "$user" ps -eo args= | grep -E 'crewline|Crewline' | grep -qE '[0-9a-f]{64}'; then
  seen=yes
else
  seen=no
fi
echo "secret visible to $user in ps: $seen (want no)"

[ "$code" = 401 ] && [ "$seen" = no ]
