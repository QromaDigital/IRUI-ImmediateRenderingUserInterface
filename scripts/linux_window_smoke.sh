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
background='#1A1A24' # the `windowed` example's own background colour
tmp=$(mktemp -d)
weston_pid=
cleanup() {
  [[ -z $weston_pid ]] || kill "$weston_pid" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
export IRUI_SMOKE_SECONDS=5

fail() {
  echo "FAIL $*"
  exit 1
}

# painted IMAGE: fail unless the window's background fills a good part of it.
painted() {
  local pixels
  pixels=$(convert "$1" -depth 8 -alpha off -fill black +opaque "$background" \
    -fill white -opaque "$background" -format '%[fx:int(mean*w*h+0.5)]' info:)
  ((pixels > 50000)) || fail "only $pixels pixels of the window were drawn"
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
    sleep 3
    import -window root "$tmp/x11.png"
    wait "$app"'
  painted "$tmp/x11.png"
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
  sleep 3
  (cd "$tmp" && weston-screenshooter)
  wait "$app"
  painted "$(compgen -G "$tmp/wayland-screenshot-*.png")"
  echo "PASS OpenGL window drawn on Wayland"
  ;;
*)
  fail "usage: $0 no-driver|opengl"
  ;;
esac
