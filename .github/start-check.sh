#!/usr/bin/env bash
# Starts a built program on Linux or macOS and checks that it stays open without a failure in its
# log. Leaves a screenshot, the output and the log in start-check/.
set -euo pipefail

if [ "$#" -lt 1 ] || [ "$#" -gt 3 ]; then
  echo "usage: $0 <program> [<version it must report> [<log folder>]]" >&2
  exit 2
fi

program="$1"
version="${2:-}"
system="$(uname -s)"
if [ "$system" = "Darwin" ]; then
  data_dir="${HOME}/Library/Application Support/eve-means-of-profit"
else
  data_dir="${HOME}/.local/share/eve-means-of-profit"
fi
log_dir="${3:-${data_dir}/logs}"

mkdir -p start-check
app_pid=""
xvfb_pid=""
cleanup() {
  # Stop only the processes started here.
  for pid in "$app_pid" "$xvfb_pid"; do
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
    fi
  done
  for pid in "$app_pid" "$xvfb_pid"; do
    if [ -n "$pid" ]; then
      wait "$pid" 2>/dev/null || true
    fi
  done
}
trap cleanup EXIT

if [ "$system" = "Linux" ]; then
  Xvfb :99 -screen 0 1280x800x24 >start-check/xvfb.log 2>&1 &
  xvfb_pid=$!
  export DISPLAY=:99
  if command -v xdpyinfo >/dev/null 2>&1; then
    probe=(xdpyinfo -display :99)
  else
    probe=(import -display :99 -window root png:-)
  fi
  ready=0
  for _ in $(seq 1 100); do
    if "${probe[@]}" >/dev/null 2>&1; then
      ready=1
      break
    fi
    if ! kill -0 "$xvfb_pid" 2>/dev/null; then
      echo "Xvfb exited before it was ready" >&2
      cat start-check/xvfb.log >&2 || true
      exit 1
    fi
    sleep 0.2
  done
  if [ "$ready" -ne 1 ]; then
    echo "Xvfb did not answer on :99" >&2
    cat start-check/xvfb.log >&2 || true
    exit 1
  fi
fi

# Only a log written after this moment belongs to this start.
started=start-check/started
: >"$started"
sleep 1

"$program" >start-check/stdout.log 2>start-check/stderr.log &
app_pid=$!

sleep 20

screenshot_ok=1
if [ "$system" = "Darwin" ]; then
  screencapture -x start-check/screenshot.png || screenshot_ok=0
else
  import -window root start-check/screenshot.png || screenshot_ok=0
fi
if [ ! -s start-check/screenshot.png ]; then
  screenshot_ok=0
fi

failed=0
if kill -0 "$app_pid" 2>/dev/null; then
  echo "App is running (pid $app_pid)"
else
  status=0
  wait "$app_pid" || status=$?
  echo "App exited with code $status"
  echo "--- stdout ---"
  cat start-check/stdout.log || true
  echo "--- stderr ---"
  cat start-check/stderr.log || true
  failed=1
fi

logs=0
reported=0
if [ -d "$log_dir" ]; then
  while IFS= read -r log; do
    logs=$((logs + 1))
    cp "$log" start-check/
    # A failed start keeps the process alive behind a message box.
    if grep -E '^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} panic( |$)|The app could not start' "$log"; then
      failed=1
    fi
    if grep -qF "EVE Means of Profit $version started on " "$log"; then
      reported=1
    fi
  done < <(find "$log_dir" -name 'start-*.log' -newer "$started")
fi
if [ "$logs" -eq 0 ]; then
  echo "No app log file found in ${log_dir}" >&2
  failed=1
elif [ -n "$version" ] && [ "$reported" -ne 1 ]; then
  echo "The app did not start as version $version" >&2
  failed=1
fi

if [ "$screenshot_ok" -ne 1 ]; then
  echo "Screenshot failed" >&2
  # A release is judged by the program alone: a build machine that takes no pictures must not stop it.
  if [ -z "$version" ]; then
    failed=1
  fi
fi
exit "$failed"
