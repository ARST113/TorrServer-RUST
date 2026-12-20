#!/usr/bin/env bash
# Build and sign the Seedpipe TV APK with the Android SDK and NDK.
# In CI, --unsigned writes seedpipe-tv-unsigned.apk to the output directory.
# --sign-only consumes that file without running the compiler again.
#
# --yaos (with any of the above) builds the variant for Yandex stations (YaOS), which refuse
# apps that ask for REQUEST_INSTALL_PACKAGES: the same app without that permission, so it tells
# of new releases but does not install them (Updater.canInstall). Its files are
# seedpipe-tv-yaos-unsigned.apk and seedpipe-tv-yaos.apk. Signed with the same key, it has the
# same package and signature as the other APK, so either installs over the other.
#
# --abi=armeabi-v7a or --abi=arm64-v8a (with any of the above but --yaos) packs that ABI's library
# alone, for a smaller download: seedpipe-tv-ABI-unsigned.apk and seedpipe-tv-ABI.apk, otherwise
# the same app, with the same package, versionCode and signature as the APK with both. Without it
# SEEDPIPE_TV_ABIS picks the ABIs packed (default: both) and the names stay seedpipe-tv*.apk.
#
# versionName is the workspace version and versionCode is derived from it
# (.github/scripts/version.sh), so every release installs over the last one;
# SEEDPIPE_TV_VERSION_CODE overrides the code. The manifest holds placeholders.
# SEEDPIPE_BUILD_COMMIT and SEEDPIPE_BUILD_DATE default to the git checkout's.
#
# Signing: SEEDPIPE_TV_KEYSTORE names a release keystore, with its password in
# SEEDPIPE_TV_KEYSTORE_PASS and optionally SEEDPIPE_TV_KEY_ALIAS and
# SEEDPIPE_TV_KEY_PASS (apksigner prompts for what is missing). Without it the
# APK is signed with a per-machine debug key, which Android treats as another
# publisher: such a build cannot update a release-signed install.
set -euo pipefail

usage='usage: build.sh [--unsigned|--sign-only] [--yaos|--abi=armeabi-v7a|--abi=arm64-v8a]'
mode='' yaos='' only_abi=''
for arg in "$@"; do
  case "$arg" in
    --yaos) yaos=1 ;;
    --abi=armeabi-v7a|--abi=arm64-v8a) [[ -z "$only_abi" ]] || { echo "$usage" >&2; exit 2; }; only_abi=${arg#--abi=} ;;
    --unsigned|--sign-only) [[ -z "$mode" ]] || { echo "$usage" >&2; exit 2; }; mode=$arg ;;
    *) echo "$usage" >&2; exit 2 ;;
  esac
done
[[ -z "$yaos" || -z "$only_abi" ]] || { echo "$usage" >&2; exit 2; }
apk_name=seedpipe-tv${yaos:+-yaos}${only_abi:+-$only_abi}
read -r -a abis <<< "${only_abi:-${SEEDPIPE_TV_ABIS:-armeabi-v7a arm64-v8a}}"

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:?Set ANDROID_HOME to the Android SDK}}
tools="$sdk/build-tools/${ANDROID_BUILD_TOOLS:-37.0.0}"
# The platform the app compiles against: android-37.2, the newest stable release of the
# manifest's targetSdkVersion (37), as CI and releases pin (PLATFORM_VERSION), so a local build
# sees the same android.jar; SEEDPIPE_TV_PLATFORM names another (it needs API 37 for
# ACCESS_LOCAL_NETWORK). Not the newest installed: a preview SDK would compile code that CI then
# refuses, and the reverse.
target_sdk=$(sed -n 's/.*android:targetSdkVersion="\([0-9][0-9]*\)".*/\1/p' "$root/android/tv/src/main/AndroidManifest.xml")
platform_name=${SEEDPIPE_TV_PLATFORM:-android-37.2}
if [[ -z "${SEEDPIPE_TV_PLATFORM:-}" && ! "$platform_name" =~ ^android-${target_sdk:?no targetSdkVersion in the manifest}(\.[0-9]+)?$ ]]; then
  echo "The default platform $platform_name is no release of targetSdkVersion $target_sdk: update both" >&2
  exit 2
fi
platform="$sdk/platforms/$platform_name/android.jar"
if [[ ! -f "$platform" ]]; then
  echo "No Android platform at $platform: install \"platforms;$platform_name\" with sdkmanager," >&2
  echo "or set SEEDPIPE_TV_PLATFORM to compile against another (not what CI uses)" >&2
  exit 2
fi
java_bin=${JAVA_HOME:+$JAVA_HOME/bin/}
export JAVA_HOME
target_dir=${CARGO_TARGET_DIR:-$root/target}
output=${SEEDPIPE_TV_OUTPUT_DIR:-$root/target/android-tv}
mkdir -p "$output"
output=$(cd "$output" && pwd)
work=$(mktemp -d "$output/build.XXXXXX")
trap 'rm -rf "$work"' EXIT

versions=$(bash .github/scripts/version.sh)
version_name=$(sed -n 's/^version=//p' <<< "$versions")
version_code=${SEEDPIPE_TV_VERSION_CODE:-$(sed -n 's/^android_version_code=//p' <<< "$versions")}
if [[ ! "$version_code" =~ ^[1-9][0-9]{0,9}$ ]] || (( version_code > 2100000000 )); then
  echo "versionCode $version_code is not an integer from 1 to 2100000000" >&2
  exit 2
fi
# Release CI separates compilation from the step that receives credentials.
# Local builds still compile and sign in one invocation.
case "$mode" in
  --sign-only) mv "$output/$apk_name-unsigned.apk" "$work/aligned.apk" ;;
  --unsigned|'')
    # The commit and date the library reports (seedpipe --version, Settings > About). Release CI
    # passes the tagged commit; a local build takes them from git, with -dirty for uncommitted
    # changes to tracked files. Outside a git checkout both stay unset and the version shows alone.
    if [[ -z "${SEEDPIPE_BUILD_COMMIT:-}" ]] && commit=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null); then
      git -C "$root" diff --quiet HEAD -- 2>/dev/null || commit+=-dirty
      export SEEDPIPE_BUILD_COMMIT=$commit
    fi
    if [[ -z "${SEEDPIPE_BUILD_DATE:-}" ]] && build_date=$(git -C "$root" log -1 --format=%cs 2>/dev/null); then
      export SEEDPIPE_BUILD_DATE=$build_date
    fi

    # The APK carries the library, so it carries the license and notices too (Apache-2.0 section
    # 4); Settings > About > Open-source licenses shows them from assets/. THIRD-PARTY-LICENSES.txt
    # (the Rust crates' and bundled assets' notices, .github/scripts/third-party-licenses.sh) goes in
    # when it has been generated; release CI generates it and checks that the APK carries it.
    mkdir -p "$work/assets"
    for notice in LICENSE NOTICE; do
      if [[ ! -f "$root/$notice" ]]; then
        echo "No $notice at the repository root: the APK must ship it (Settings > About > Open-source licenses)" >&2
        exit 2
      fi
      cp "$root/$notice" "$work/assets/$notice"
    done
    if [[ -f "$root/THIRD-PARTY-LICENSES.txt" ]]; then
      cp "$root/THIRD-PARTY-LICENSES.txt" "$work/assets/THIRD-PARTY-LICENSES.txt"
    else
      echo "No THIRD-PARTY-LICENSES.txt at the repository root: the APK leaves it out" \
        "(make licenses writes it)" >&2
    fi

    app="$root/android/tv/src/main"
    manifest="$app/AndroidManifest.xml"
    if [[ -n "$yaos" ]]; then
      # The manifest without its REQUEST_INSTALL_PACKAGES line; the build fails if none is left out.
      manifest="$work/AndroidManifest.xml"
      grep -v 'android:name="android.permission.REQUEST_INSTALL_PACKAGES"' "$app/AndroidManifest.xml" > "$manifest"
      if cmp -s "$app/AndroidManifest.xml" "$manifest" || grep -q 'REQUEST_INSTALL_PACKAGES"' "$manifest"; then
        echo "--yaos: no <uses-permission> line for REQUEST_INSTALL_PACKAGES to leave out of the manifest" >&2
        exit 1
      fi
    fi
    mkdir -p "$work/gen" "$work/classes" "$work/dex"
    "$tools/aapt2" compile --dir "$app/res" -o "$work/resources.zip"
    "$tools/aapt2" link -I "$platform" --manifest "$manifest" \
      --version-code "$version_code" --version-name "$version_name" --replace-version \
      -A "$work/assets" --java "$work/gen" -o "$work/unsigned.apk" "$work/resources.zip"
    sources=()
    while IFS= read -r -d '' source; do sources+=("$source"); done \
      < <(find "$app/java" "$work/gen" -type f -name '*.java' -print0)
    "${java_bin}javac" --release 17 -classpath "$platform" -d "$work/classes" "${sources[@]}"
    "${java_bin}jar" cf "$work/classes.jar" -C "$work/classes" .
    "$tools/d8" --min-api 26 --lib "$platform" --output "$work/dex" "$work/classes.jar"
    (cd "$work/dex" && zip -q "$work/unsigned.apk" classes.dex)

    case $(uname -s) in
      Darwin) ndk_host=darwin-x86_64 ;;
      *) ndk_host=linux-x86_64 ;;
    esac
    ndk_bin="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the Android NDK}/toolchains/llvm/prebuilt/$ndk_host/bin"
    # Every `native` method the app declares, as the JNI symbol the .so must export.
    jni_symbols=()
    while IFS= read -r source; do
      class=${source#"$app/java/"}
      class=${class%.java}
      prefix="Java_${class//\//_}_"
      while IFS= read -r method; do jni_symbols+=("$prefix$method"); done \
        < <(sed -nE 's/.*(^|[^A-Za-z0-9_])native [][A-Za-z0-9_<>.]+ ([A-Za-z0-9_]+)\(.*/\2/p' "$source")
    done < <(find "$app/java" -type f -name '*.java' | sort)
    if [[ ${#jni_symbols[@]} -eq 0 ]]; then
      echo "No native methods found in $app/java" >&2
      exit 1
    fi

    # Fail the build on a library Java cannot bind to or Android cannot map.
    check_library() {
      local library=$1 symbol align
      local exported
      exported=$("$ndk_bin/llvm-nm" -D --defined-only "$library")
      for symbol in "${jni_symbols[@]}"; do
        if ! grep -qE " T $symbol\$" <<< "$exported"; then
          echo "$library does not export $symbol" >&2
          exit 1
        fi
      done
      while read -r align; do
        if (( align < 16384 )); then
          echo "$library has a LOAD segment aligned to $align bytes, not 16 KB" >&2
          exit 1
        fi
      done < <("$ndk_bin/llvm-readelf" -lW "$library" | awk '$1 == "LOAD" { print $NF }')
    }

    for abi in "${abis[@]}"; do
      case "$abi" in
        armeabi-v7a) target=armv7-linux-androideabi ;;
        arm64-v8a) target=aarch64-linux-android ;;
        *) echo "Unsupported ABI: $abi" >&2; exit 2 ;;
      esac
      # The default features, as in every other release build.
      bash .github/scripts/build-android.sh "$target" --lib
      library="lib/$abi/libseedpipe.so"
      mkdir -p "$work/lib/$abi"
      cp "$target_dir/$target/release/libseedpipe.so" "$work/$library"
      check_library "$work/$library"
      (cd "$work" && zip -q -0 unsigned.apk "$library")
    done
    "$tools/zipalign" -P 16 -f 4 "$work/unsigned.apk" "$work/aligned.apk"
    if [[ "$mode" == --unsigned ]]; then
      mv "$work/aligned.apk" "$output/$apk_name-unsigned.apk"
      exit 0
    fi
    ;;
esac
# Keep the debug key outside target/: `cargo clean` must not change the
# signature, or Android refuses updates and the app has to be reinstalled.
keystore=${SEEDPIPE_TV_KEYSTORE:-$HOME/.android/seedpipe-tv-debug.keystore}
if [[ -z "${SEEDPIPE_TV_KEYSTORE:-}" && ! -f "$keystore" && -f "$output/debug.keystore" ]]; then
  mkdir -p "$(dirname "$keystore")"
  mv "$output/debug.keystore" "$keystore"
fi
if [[ ! -f "$keystore" && -z "${SEEDPIPE_TV_KEYSTORE:-}" ]]; then
  # A fresh machine (a CI runner) may have no ~/.android yet. keytool reports
  # errors on stdout, which callers capture, so send its output to stderr.
  mkdir -p "$(dirname "$keystore")"
  "${java_bin}keytool" -genkeypair -keystore "$keystore" -storepass android -keypass android \
    -keyalg RSA -keysize 2048 -validity 10000 -alias androiddebugkey -dname "CN=Android Debug" >&2
fi
if [[ -n "${SEEDPIPE_TV_KEYSTORE:-}" ]]; then
  # Passwords go through the environment, never the command line.
  sign=(--ks "$keystore")
  if [[ -n "${SEEDPIPE_TV_KEYSTORE_PASS:-}" ]]; then
    sign+=(--ks-pass env:SEEDPIPE_TV_KEYSTORE_PASS)
  fi
  if [[ -n "${SEEDPIPE_TV_KEY_ALIAS:-}" ]]; then
    sign+=(--ks-key-alias "$SEEDPIPE_TV_KEY_ALIAS")
  fi
  if [[ -n "${SEEDPIPE_TV_KEY_PASS:-}" ]]; then
    sign+=(--key-pass env:SEEDPIPE_TV_KEY_PASS)
  fi
  "$tools/apksigner" sign "${sign[@]}" --out "$work/seedpipe-tv.apk" "$work/aligned.apk"
  echo "Signed $version_name (versionCode $version_code) with $keystore" >&2
else
  "$tools/apksigner" sign --ks "$keystore" --ks-pass pass:android \
    --out "$work/seedpipe-tv.apk" "$work/aligned.apk"
  echo "Signed $version_name (versionCode $version_code) with the debug key $keystore" >&2
fi
"$tools/apksigner" verify "$work/seedpipe-tv.apk"
# The manifest sets extractNativeLibs="false": Android maps each .so straight
# from the APK, which needs it stored (not deflated) and 16 KB aligned.
"$tools/zipalign" -c -P 16 4 "$work/seedpipe-tv.apk"
deflated=$(unzip -v "$work/seedpipe-tv.apk" | awk '$NF ~ /^lib\/.*\.so$/ && $2 != "Stored" { print $NF }')
if [[ -n "$deflated" ]]; then
  echo "Compressed native libraries in the APK: $deflated" >&2
  exit 1
fi
# An APK named for one ABI must carry that library alone, and the plain one every ABI asked for.
want_abis=$(printf '%s\n' "${abis[@]}" | sort)
got_abis=$(unzip -Z1 "$work/seedpipe-tv.apk" | sed -n 's|^lib/\([^/]*\)/.*|\1|p' | sort)
if [[ "$got_abis" != "$want_abis" ]]; then
  echo "$apk_name.apk carries libraries for ${got_abis//$'\n'/ } instead of ${want_abis//$'\n'/ }" >&2
  exit 1
fi
# The installer permission is what tells the two variants apart (Updater.canInstall).
permissions=$("$tools/aapt2" dump permissions "$work/seedpipe-tv.apk")
if grep -q "android.permission.REQUEST_INSTALL_PACKAGES" <<< "$permissions"; then can_install=1; else can_install=; fi
if [[ -n "$yaos" && -n "$can_install" ]]; then
  echo "$apk_name.apk asks for REQUEST_INSTALL_PACKAGES, which Yandex stations refuse" >&2
  exit 1
elif [[ -z "$yaos" && -z "$can_install" ]]; then
  echo "$apk_name.apk does not ask for REQUEST_INSTALL_PACKAGES: it could not install updates" >&2
  exit 1
fi
mv "$work/seedpipe-tv.apk" "$output/$apk_name.apk"
printf '%s\n' "$output/$apk_name.apk"
