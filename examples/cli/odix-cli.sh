# Sourced by the example scripts: sets ODIX to the odix-cli to run.
# Order: $ODIX_CLI, odix-cli on the PATH, then this workspace's target/release or target/debug.
if [ -n "${ODIX_CLI:-}" ]; then
  ODIX=$ODIX_CLI
elif command -v odix-cli >/dev/null 2>&1; then
  ODIX=odix-cli
else
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
  for c in "$root"/target/release/odix-cli "$root"/target/release/odix-cli.exe \
           "$root"/target/debug/odix-cli "$root"/target/debug/odix-cli.exe; do
    if [ -x "$c" ]; then ODIX=$c; break; fi
  done
fi
if [ -z "${ODIX:-}" ]; then
  echo "odix-cli not found: build it with 'cargo build --release -p odix-tools' or set ODIX_CLI" >&2
  exit 1
fi
