#!/usr/bin/env bash
# Record updated widescreen demo GIFs for README.md from the live zensmu TUI and GUI.
#
# Captures every tab (Monitor, CPU, Memory, Test, System) and scrolls through
# overflowing cards/sections so the full v0.13+ UI is showcased:
#   - docs/assets/zensmu-top.gif  (1024x576, Kitty + zensmu top)
#   - docs/assets/zensmu-gui.gif  (1024x592, zensmu-gui @ ui_zoom=0.85)
#
# Usage:
#   packaging/scripts/update-gifs.sh [--tui] [--gui] [--build]
#
# Requirements: xvfb-run, xdotool, ffmpeg, kitty (for TUI)
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_DIR="${REPO_ROOT}/docs/assets"
DO_TUI=1
DO_GUI=1
DO_BUILD=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --tui)
            DO_TUI=1
            DO_GUI=0
            shift
            ;;
        --gui)
            DO_TUI=0
            DO_GUI=1
            shift
            ;;
        --build)
            DO_BUILD=1
            shift
            ;;
        -h|--help)
            sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
    esac
done

for cmd in xvfb-run xdotool ffmpeg; do
    command -v "$cmd" >/dev/null 2>&1 || {
        echo "error: missing required tool '$cmd'" >&2
        exit 1
    }
done
if [[ "$DO_TUI" -eq 1 ]]; then
    command -v kitty >/dev/null 2>&1 || {
        echo "error: missing required tool 'kitty'" >&2
        exit 1
    }
fi

if [[ "$DO_BUILD" -eq 1 ]]; then
    echo "==> Building release binaries..."
    (cd "$REPO_ROOT" && cargo build --release --workspace --locked)
fi

resolve_bin() {
    local name="$1"
    if [[ -x "${REPO_ROOT}/target/release/${name}" ]]; then
        echo "${REPO_ROOT}/target/release/${name}"
    elif command -v "$name" >/dev/null 2>&1; then
        command -v "$name"
    else
        echo "error: binary '$name' not found (run with --build)" >&2
        exit 1
    fi
}

ZENSMU_BIN="$(resolve_bin zensmu)"
ZENSMU_GUI_BIN="$(resolve_bin zensmu-gui)"

WORK="$(mktemp -d)"
cleanup() {
    rm -rf "$WORK"
}
trap cleanup EXIT

mkdir -p "$OUT_DIR"

encode_gif() {
    local src_mp4="$1"
    local dst_gif="$2"
    local fps="${3:-4}"
    local palette="${WORK}/palette.png"

    ffmpeg -y -v error -i "$src_mp4" \
        -vf "fps=${fps},palettegen=max_colors=160:stats_mode=diff" \
        "$palette"
    ffmpeg -y -v error -i "$src_mp4" -i "$palette" \
        -lavfi "fps=${fps}[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle" \
        -loop 0 \
        "$dst_gif"
}

record_tui_gif() {
    local raw_vid="${WORK}/tui_raw.mkv"
    local out_gif="${OUT_DIR}/zensmu-top.gif"
    local tcmd=("$ZENSMU_BIN" "top" "--interval" "250ms")
    if sudo -n true >/dev/null 2>&1; then
        tcmd=("sudo" "-n" "$ZENSMU_BIN" "top" "--interval" "250ms")
    fi

    echo "==> Recording zensmu top (1024x576) -> ${out_gif}"
    xvfb-run -a -s "-screen 0 1024x576x24" bash -c '
        set -euo pipefail
        export LIBGL_ALWAYS_SOFTWARE=1

        kitty \
            -o linux_display_server=x11 \
            -o remember_window_size=no \
            -o initial_window_width=1024 \
            -o initial_window_height=576 \
            -o font_size=10.0 \
            -o background=#0b0e16 \
            -o foreground=#e2e7ee \
            -o window_padding_width=4 \
            -o confirm_os_window_close=0 \
            "$@" >/dev/null 2>&1 &
        APP_PID=$!

        WID=""
        for _ in $(seq 1 40); do
            WID="$(xdotool search --onlyvisible --class kitty 2>/dev/null | head -n1 || true)"
            [[ -n "$WID" ]] && break
            sleep 0.15
        done
        if [[ -n "$WID" ]]; then
            xdotool windowmove "$WID" 0 0 windowsize "$WID" 1024 576
            xdotool windowfocus "$WID" 2>/dev/null || true
        fi
        # Click inside window so X11 real XTest events target Kitty cleanly without a WM
        xdotool mousemove 500 300 click 1
        # Let live telemetry & sparklines populate before recording starts
        sleep 2.5

        ffmpeg -y -v error -f x11grab -framerate 5 -video_size 1024x576 -i "$DISPLAY" \
            -c:v libx264 -preset ultrafast -crf 10 "'"$raw_vid"'" >/dev/null 2>&1 &
        REC_PID=$!

        # 1. Monitor tab (gauges, plots, clocks/voltages/conflicts, memory & CO/PBO summary)
        sleep 1.8

        # 2. CPU tab: Tab nav leaves nothing preselected; Down x2 selects CO All-Core (-1 preview)
        xdotool key 2
        sleep 0.9
        xdotool key Down
        sleep 0.25
        xdotool key Down
        sleep 0.5
        # Stage a preview margin (-1 step) on CO All-Core
        xdotool key Left
        sleep 0.8
        # Step down into PBO Limits
        for _ in $(seq 1 11); do
            xdotool key Down
            sleep 0.08
        done
        sleep 1.2
        # Step down into CPU Clocks, Boost & EPP (sysfs) across Boost / Max Clock / Governor / EPP / SMT
        for _ in $(seq 1 5); do
            xdotool key Down
            sleep 0.12
        done
        sleep 0.9
        for _ in $(seq 1 4); do
            xdotool key Down
            sleep 0.65
        done
        # Open dry-run preview modal on staged change, then cancel cleanly with Esc & undo (u)
        xdotool key a
        sleep 1.3
        xdotool key Escape
        sleep 0.3
        xdotool key u
        sleep 0.3

        # 3. Memory tab: Primary UMC timings -> PHY/CS/PStates -> Edit Memory scroll & Help strip
        xdotool key 3
        sleep 1.4
        xdotool key v
        sleep 1.2
        xdotool key Next
        sleep 1.0
        xdotool key Down
        sleep 0.9

        # 4. Test tab: Core-Cycler -> Memory Stress -> Undervolt Sweep
        xdotool key 4
        sleep 1.0
        xdotool key m
        sleep 1.1
        xdotool key m
        sleep 1.0

        # 5. System tab: Persistence, Enforce watchdog, ACPI/Thermal/Clock Conflicts & Driver Safety
        xdotool key 5
        sleep 1.9

        # Return to Monitor briefly before loop restart
        xdotool key 1
        sleep 0.8

        kill -INT "$REC_PID" 2>/dev/null || true
        wait "$REC_PID" 2>/dev/null || true
        kill "$APP_PID" 2>/dev/null || true
        wait "$APP_PID" 2>/dev/null || true
    ' -- "${tcmd[@]}"

    encode_gif "$raw_vid" "$out_gif" 4
    echo "    wrote $(du -h "$out_gif" | awk '{print $1}') -> ${out_gif}"
}

record_gui_gif() {
    local raw_vid="${WORK}/gui_raw.mkv"
    local out_gif="${OUT_DIR}/zensmu-gui.gif"
    local fake_cfg="${WORK}/xdg_config"
    mkdir -p "${fake_cfg}/zensmu"
    cat > "${fake_cfg}/zensmu/gui.toml" <<'EOF'
ui_zoom = 0.85
poll_interval_ms = 500
sidebar_width = 186.0
active_tab = "monitor"
EOF

    echo "==> Recording zensmu-gui (1024x592) -> ${out_gif}"
    xvfb-run -a -s "-screen 0 1024x592x24" bash -c '
        set -euo pipefail
        export LIBGL_ALWAYS_SOFTWARE=1
        export XDG_CONFIG_HOME="'"$fake_cfg"'"

        "'"$ZENSMU_GUI_BIN"'" >/dev/null 2>&1 &
        APP_PID=$!

        WID=""
        for _ in $(seq 1 40); do
            WID="$(xdotool search --onlyvisible --class zensmu-gui 2>/dev/null | head -n1 || xdotool search --name zensmu 2>/dev/null | head -n1 || true)"
            [[ -n "$WID" ]] && break
            sleep 0.15
        done
        if [[ -n "$WID" ]]; then
            xdotool windowmove "$WID" 0 0 windowsize "$WID" 1024 592
            xdotool windowfocus "$WID" 2>/dev/null || true
        fi
        # Wait for hardware probe, live plots, and startup memory snapshot refresh
        sleep 3.0

        ffmpeg -y -v error -f x11grab -framerate 5 -video_size 1024x592 -i "$DISPLAY" \
            -c:v libx264 -preset ultrafast -crf 10 "'"$raw_vid"'" >/dev/null 2>&1 &
        REC_PID=$!

        click_tab() {
            # Sidebar navigation button centers at 1024x592, zoom 0.85, sidebar_width 186:
            # 1=Monitor (134), 2=CPU (190), 3=Memory (246), 4=Test (302), 5=System (366)
            local y="$1"
            xdotool mousemove 80 "$y" click 1
            sleep 0.25
        }

        scroll_down() {
            local steps="$1"
            # Hover the outer CentralPanel margin so nested horizontal/code ScrollAreas never trap wheel events
            xdotool mousemove 985 320
            xdotool click --repeat "$steps" --delay 35 5
        }

        scroll_up() {
            local steps="$1"
            xdotool mousemove 985 320
            xdotool click --repeat "$steps" --delay 35 4
        }

        hover_at() {
            xdotool mousemove "$1" "$2"
        }

        # 1. Monitor tab: Top gauges + rolling charts -> Clocks, Voltages, Memory & Active SMU
        sleep 1.6
        scroll_down 9
        sleep 1.4
        scroll_down 9
        sleep 1.3

        # 2. CPU tab: starts at top (Curve Optimizer & Shaper) -> CPU Clocks/EPP/SMT -> PBO Limits + BIOS Help
        click_tab 190
        hover_at 310 265
        sleep 1.5
        scroll_down 9
        sleep 1.4
        scroll_down 10
        hover_at 300 280
        sleep 1.6

        # 3. Memory tab: starts at top (UMC Timings) -> Per-Rank Refresh/P-States -> Edit Memory (AOD / UMC SMN)
        click_tab 246
        hover_at 600 120
        sleep 1.5
        scroll_down 8
        sleep 1.4
        scroll_down 9
        sleep 1.4

        # 4. Test tab: starts at top (Core-Cycler) -> Memory Stress -> Undervolt Sweep
        click_tab 302
        hover_at 600 120
        sleep 1.5
        scroll_down 10
        sleep 1.5

        # 5. System tab: starts at top (Persistence & Conflicts) -> Recorder/Exporter -> TOML & Rollback
        click_tab 366
        hover_at 600 120
        sleep 1.6
        scroll_down 8
        sleep 1.5
        scroll_down 8
        sleep 1.5

        # Return cleanly to Monitor and scroll back to top for a seamless loop
        click_tab 134
        scroll_up 22
        hover_at 600 120
        sleep 1.0

        kill -INT "$REC_PID" 2>/dev/null || true
        wait "$REC_PID" 2>/dev/null || true
        kill "$APP_PID" 2>/dev/null || true
        wait "$APP_PID" 2>/dev/null || true
    '

    encode_gif "$raw_vid" "$out_gif" 4
    echo "    wrote $(du -h "$out_gif" | awk '{print $1}') -> ${out_gif}"
}

if [[ "$DO_TUI" -eq 1 ]]; then
    record_tui_gif
fi
if [[ "$DO_GUI" -eq 1 ]]; then
    record_gui_gif
fi

echo "==> Done."
