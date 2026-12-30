# Runs a server, and stops it once nobody has used it for a while. This is the first process of the
# generator's container, so when it ends, the container and everything in it end too.
#
# Usage: watchdog <turn file> <idle seconds> <server> [arguments]
#
# Whoever makes a picture holds a lock on the turn file, and touches it before and after.
turn=$1 idle=$2
shift 2
"$@" &
server=$!
trap 'kill "$server" 2>/dev/null' TERM INT

quiet() {
  last=$(stat -c %Y "$turn" 2>/dev/null) || last=0
  [ $(($(date +%s) - last)) -ge "$idle" ]
}

stop() {
  kill "$server" 2>/dev/null
  wait "$server"
  exit 0
}

while kill -0 "$server" 2>/dev/null; do
  sleep "${TICK:-5}" &
  wait $!
  quiet || continue
  # Without the file nobody can say that they use the server.
  [ -r "$turn" ] || stop
  exec 9<"$turn"
  # The lock is kept until the server is gone, so nobody can start a picture on it meanwhile.
  if flock -n 9 && quiet; then
    stop
  fi
  exec 9<&-
done
wait "$server"
