#!/usr/bin/env bash
# The one command that builds the testkit's lab plugins (testkit/plugins) from source, used by CI and by the export
# proof alike: cmake + ninja at nice 15 into target.noindex/plugins, then their tests (ctest).
#
#   tools/build-plugins.sh           # the SDKs must already be fetched; they are verified against their pins
#   tools/build-plugins.sh --fetch   # first fetch a missing SDK by its pin (tools/fetch-vst3-subs.sh --superproject,
#                                    # tools/fetch-au-sdk.sh), then verify it the same way
#
# Needs SUMMONER_VST3_SDK_CACHE and SUMMONER_AU_SDK_CACHE (the fetch caches). Fails closed: an SDK that is missing (and
# not fetched), or not its pin, stops the build (tools/vst3-sdk.sh, tools/au-sdk.sh); nothing is skipped.
# Never installed anywhere: the hosts load the built bundles by absolute path from target.noindex/plugins (never a
# system plugin folder). The VST3 bundles land in target.noindex/plugins/vst3/, the AU v2 bundles in
# target.noindex/plugins/au/ (registered in-process by the host from there).
#
# SUMMONER_LAB_FIXTURE_CLASS_NAME (optional): the VST3 class name of the named fixture,
# target.noindex/plugins/vst3/summoner-lab-named.vst3 (the lab synth under that name, for a host's tests that look a
# plugin up by its name; testkit/plugins/CMakeLists.txt has the rules). Unset: its default, "Summoner Lab Named". No
# other bundle changes with it.
#
#   SUMMONER_LAB_FIXTURE_CLASS_NAME="Some Synth" tools/build-plugins.sh
set -euo pipefail

fetch=0
case "${1:-}" in
  '') ;;
  --fetch) fetch=1 ;;
  *) echo "usage: tools/build-plugins.sh [--fetch]" >&2; exit 2 ;;
esac
root="$(cd "$(dirname "$0")/.." && pwd)"
build="$root/target.noindex/plugins"
for t in cmake ninja; do
  command -v "$t" >/dev/null || { echo "build-plugins: $t not found" >&2; exit 2; }
done
# The VST3 SDK, verified against testkit/plugins/vst3-sdk.pins (tools/vst3-sdk.sh refuses a tree that is not its pin);
# with --fetch, fetched by those pins first when the verification finds none.
if [ "$fetch" = 1 ] && ! "$root/tools/vst3-sdk.sh" >/dev/null 2>&1; then
  "$root/tools/fetch-vst3-subs.sh" --superproject
fi
sdk=$("$root/tools/vst3-sdk.sh")
cmake_args=()
case "$(uname -s)" in
  Darwin)
    # The AudioUnitSDK, verified by its own pin, is used by the macOS fixtures.
    if [ "$fetch" = 1 ] && [ ! -e "${SUMMONER_AU_SDK_CACHE:?set SUMMONER_AU_SDK_CACHE}/AudioUnitSDK-1.4.0" ]; then
      "$root/tools/fetch-au-sdk.sh"
    fi
    ausdk=$("$root/tools/au-sdk.sh")
    cmake_args+=("-DSUMMONER_AU_SDK_ROOT=$ausdk")
    ;;
  Linux) ;;
  MINGW* | MSYS* | CYGWIN*)
    # Windows (Git Bash): MSVC from a developer environment (VsDevCmd, or CI's msvc-dev-cmd), and CMake given
    # Windows paths.
    command -v cl >/dev/null || { echo "build-plugins: cl not found (run from a Visual Studio developer environment)" >&2; exit 2; }
    root=$(cygpath -m "$root")
    build=$(cygpath -m "$build")
    sdk=$(cygpath -m "$sdk")
    cmake_args+=("-DCMAKE_C_COMPILER=cl" "-DCMAKE_CXX_COMPILER=cl")
    ;;
  *) echo "build-plugins: unsupported operating system" >&2; exit 2 ;;
esac
# Set (even empty, which CMake refuses): passed through. Unset: the cached value is dropped, so the default returns.
if [ -n "${SUMMONER_LAB_FIXTURE_CLASS_NAME+x}" ]; then
  cmake_args+=("-DSUMMONER_LAB_FIXTURE_CLASS_NAME=$SUMMONER_LAB_FIXTURE_CLASS_NAME")
else
  cmake_args+=("-USUMMONER_LAB_FIXTURE_CLASS_NAME")
fi
nice -n 15 cmake -S "$root/testkit/plugins" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DSUMMONER_VST3_SDK_ROOT="$sdk" "${cmake_args[@]}" >/dev/null
nice -n 15 cmake --build "$build"
if [ "$(uname -s)" = Darwin ]; then
  rm -f "$build/fswatch-selftest.log"  # the recorder appends; each ctest run checks a fresh log
fi
(cd "$build" && nice -n 15 ctest --output-on-failure)
