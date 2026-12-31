#!/usr/bin/env bash
# Opens real IRUI windows on Linux with and without a graphics driver.
#
#   bash scripts/linux_window_smoke.sh no-driver   # clear error, or the CPU window
#   bash scripts/linux_window_smoke.sh opengl      # OpenGL on X11 and on Wayland
#
# Each mode checks that the machine matches it first, so a pass cannot come
# from Vulkan. Build the two examples beforehand:
#   cargo build --features softbuffer --example windowed --example happy_path
set -euo pipefail

bin=target/debug/examples
tmp=$(mktemp -d)
weston_pid=
app=
cleanup() {
  [[ -z $app ]] || kill "$app" 2>/dev/null || true
  [[ -z $weston_pid ]] || kill "$weston_pid" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
# Leave time for driver initialization and the bounded screenshot wait.
export IRUI_SMOKE_SECONDS=15

fail() {
  echo "FAIL $*"
  exit 1
}

if compgen -G '/usr/share/vulkan/icd.d/*.json' >/dev/null; then
  fail "a Vulkan driver is installed, so this would not test OpenGL or a missing driver"
fi

case ${1:-} in
no-driver)
  if ldconfig -p | grep -q 'libEGL\.so'; then fail "libEGL is installed"; fi
  if env -u WAYLAND_DISPLAY xvfb-run -a "$bin/windowed" >"$tmp/log" 2>&1; then
    fail "the GPU window opened without a driver"
  fi
  cat "$tmp/log"
  grep -q 'NoGraphicsDriver.*libegl1.*softbuffer' "$tmp/log" || fail "the error does not say what to do"
  echo "PASS a missing driver gives a clear error"
  env -u WAYLAND_DISPLAY xvfb-run -a "$bin/happy_path"
  echo "PASS irui::run falls back to the CPU window"
  ;;
opengl)
  export bin tmp
  env -u WAYLAND_DISPLAY xvfb-run -a bash -euo pipefail -c '
    "$bin/windowed" & app=$!
    trap '\''kill "$app" 2>/dev/null || true'\'' EXIT
    python3 scripts/wait_for_window.py x11 "$app" "$tmp/x11.png"
    wait "$app"'
  echo "PASS OpenGL window drawn on X11"

  export XDG_RUNTIME_DIR=$tmp/run
  mkdir -m 700 "$XDG_RUNTIME_DIR"
  weston --backend=headless --renderer=pixman --socket=irui-smoke --idle-time=0 --debug \
    >"$tmp/weston.log" 2>&1 &
  weston_pid=$!
  for _ in {1..50}; do
    [[ -S $XDG_RUNTIME_DIR/irui-smoke ]] && break
    sleep 0.1
  done
  [[ -S $XDG_RUNTIME_DIR/irui-smoke ]] || { cat "$tmp/weston.log"; fail "weston did not start"; }
  export WAYLAND_DISPLAY=irui-smoke
  env -u DISPLAY "$bin/windowed" &
  app=$!
  python3 scripts/wait_for_window.py wayland "$app" "$tmp/wayland.png"
  wait "$app"
  app=
  echo "PASS OpenGL window drawn on Wayland"
  ;;
*)
  fail "usage: $0 no-driver|opengl"
  ;;
esac
