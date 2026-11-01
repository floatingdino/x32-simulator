#!/bin/bash
# Build the X32 Simulator HAL driver and host-side tools (no root needed).
#   driver/build/X32Simulator.driver   - the AudioServerPlugIn bundle
#   driver/build/x32_shm_client        - daemon-side test client
#   driver/build/x32_shm_selftest      - transport self test (run via ctest)
#   driver/build/x32_driver_smoketest  - loads the bundle with a fake HAL host
#   driver/build/x32_hal_probe         - post-install CoreAudio e2e probe
# Usage: driver/build.sh [--test] [extra cmake -D args...]
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
build="$here/build"

if ! command -v cmake >/dev/null 2>&1; then
    echo "cmake not found: brew install cmake" >&2
    exit 1
fi

run_tests=0
args=()
for a in "$@"; do
    if [ "$a" = "--test" ]; then run_tests=1; else args+=("$a"); fi
done

# -Wno-dev: silences CMake 4 policy warnings from libASPL's own CMakeLists.
cmake -Wno-dev -S "$here" -B "$build" -DCMAKE_BUILD_TYPE=Release ${args[@]+"${args[@]}"}
cmake --build "$build" --parallel

echo "-- built $build/X32Simulator.driver"
codesign --verify --verbose=1 "$build/X32Simulator.driver"
lipo -info "$build/X32Simulator.driver/Contents/MacOS/X32Simulator"

if [ "$run_tests" = 1 ]; then
    (cd "$build" && ctest --output-on-failure)
fi
