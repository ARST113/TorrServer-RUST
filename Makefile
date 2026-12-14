# Shortcuts for building, testing and trying seedpipe. `make` lists them.
#
# Tools are found on their own where possible: cargo (PATH, else the stable
# rustup toolchain), the Android SDK and newest NDK, a JDK 17+ and adb.
# Override any variable on the command line (`make tv-apk TV_ABIS=arm64-v8a`)
# or put your own values in .local.mk (not committed), for example:
#
#   TV_ADDR = 192.168.1.50:5555
#   TV_ABIS = armeabi-v7a
#
# Works with the GNU Make 3.81 that macOS ships.

SHELL := /bin/bash
.DEFAULT_GOAL := help

-include .local.mk

# --- Tools -----------------------------------------------------------------

ifeq ($(shell command -v cargo 2>/dev/null),)
RUST_BIN := $(firstword $(wildcard $(HOME)/.rustup/toolchains/stable-*/bin))
ifneq ($(RUST_BIN),)
# Make 3.81 runs simple recipe lines without a shell, using its own PATH, so
# name cargo by its full path; the exported PATH serves the scripts.
export PATH := $(RUST_BIN):$(PATH)
CARGO ?= $(RUST_BIN)/cargo
endif
endif
CARGO ?= cargo

ANDROID_HOME ?= $(firstword $(ANDROID_SDK_ROOT) $(wildcard $(HOME)/Library/Android/sdk $(HOME)/Android/Sdk))
ANDROID_NDK_HOME ?= $(lastword $(sort $(wildcard $(ANDROID_HOME)/ndk/*)))
JAVA_HOME ?= $(firstword $(shell /usr/libexec/java_home -v 17+ 2>/dev/null) \
  $(wildcard /opt/homebrew/opt/openjdk@21 /opt/homebrew/opt/openjdk@17 /opt/homebrew/opt/openjdk \
  /usr/local/opt/openjdk@21 /usr/local/opt/openjdk@17 /usr/local/opt/openjdk))
ADB ?= $(firstword $(shell command -v adb 2>/dev/null) $(wildcard $(ANDROID_HOME)/platform-tools/adb) adb)
export ANDROID_HOME ANDROID_NDK_HOME JAVA_HOME

TARGET_DIR := $(or $(CARGO_TARGET_DIR),target)
BIN := $(TARGET_DIR)/release/seedpipe

# The commit and date `seedpipe --version` prints, as the release workflow and
# android/tv/build.sh set them: HEAD in 12 digits, with -dirty when tracked
# files have uncommitted changes, and its commit date. Empty outside a git
# checkout, which the binary reads as unknown. Computed once (:=) and passed
# only to the builds of shipped binaries (release, android-lib, android-cli):
# the crates read them at compile time, so passing them to the debug, test and
# clippy builds would rebuild most of the workspace after every commit.
ifndef SEEDPIPE_BUILD_COMMIT
SEEDPIPE_BUILD_COMMIT := $(shell c=$$(git rev-parse --short=12 HEAD 2>/dev/null) && \
  { git diff --quiet HEAD -- 2>/dev/null || c=$$c-dirty; echo $$c; })
endif
ifndef SEEDPIPE_BUILD_DATE
SEEDPIPE_BUILD_DATE := $(shell git log -1 --format=%cs 2>/dev/null)
endif
release android-lib android-cli image: export SEEDPIPE_BUILD_COMMIT := $(SEEDPIPE_BUILD_COMMIT)
release android-lib android-cli image: export SEEDPIPE_BUILD_DATE := $(SEEDPIPE_BUILD_DATE)

# --- Settings you may override ---------------------------------------------

# Extra arguments for run/serve, e.g. make serve ARGS='--cache 128MiB'.
ARGS ?=
# What `make stream` plays, and with which player ({url} is the stream URL).
MAGNET ?=
PLAYER ?= mpv {url}
# TV box adb address (host:port) for tv-connect; ABIs packed into the APK.
TV_ADDR ?=
TV_ABIS ?= armeabi-v7a arm64-v8a
TV_PACKAGE := io.seedpipe.tv
# android/tv/build.sh writes it here whatever CARGO_TARGET_DIR is.
TV_APK := target/android-tv/seedpipe-tv.apk
# The Android platform the APK compiles against. Empty means the manifest's
# targetSdkVersion (what CI uses); if that platform is not installed, the
# newest installed one (API 33+) is used with a warning.
TV_PLATFORM ?=
# `make image`: the tag, and the architecture (amd64, arm64 or armv7; default
# this machine's, so Docker runs it without emulation).
IMAGE ?= seedpipe:dev
IMAGE_ARCH ?= $(if $(filter arm64 aarch64,$(shell uname -m)),arm64,amd64)

.PHONY: help doctor build release run serve stream need-magnet test clippy check ci hls-worker hls-test \
  android android-lib android-cli image licenses size tv-test tv-apk tv-connect tv-install \
  tv-start tv-stop tv-logs tv clean

help: ## List the targets
	@echo 'Usage: make <target> [VAR=value ...]'
	@echo
	@awk 'BEGIN {FS = ":.*## "} /^[a-z][a-zA-Z_-]*:.*## / {printf "  \033[1m%-12s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)
	@echo
	@echo 'Examples:'
	@echo "  make serve                          web console on http://127.0.0.1:7373/ui"
	@echo "  make stream MAGNET='magnet:?xt=...'  play one torrent in mpv"
	@echo '  make tv TV_ABIS=armeabi-v7a         build, install and start the TV app'

doctor: ## Show which tools were found
	@ok() { printf '  \033[32mok\033[0m   %-14s %s\n' "$$1" "$$2"; }; \
	 no() { printf '  \033[31mmiss\033[0m %-14s %s\n' "$$1" "$$2"; }; \
	 if command -v $(CARGO) >/dev/null; then ok cargo "$$($(CARGO) --version)"; else no cargo 'install Rust with rustup'; fi; \
	 if [ -d "$(ANDROID_HOME)" ]; then ok 'Android SDK' '$(ANDROID_HOME)'; else no 'Android SDK' 'set ANDROID_HOME (needed for Android targets)'; fi; \
	 if [ -d "$(ANDROID_NDK_HOME)" ]; then ok 'Android NDK' '$(ANDROID_NDK_HOME)'; else no 'Android NDK' 'install the NDK with sdkmanager, or set ANDROID_NDK_HOME'; fi; \
	 if [ -x "$(JAVA_HOME)/bin/javac" ]; then ok JDK "$$("$(JAVA_HOME)/bin/javac" -version 2>&1) at $(JAVA_HOME)"; else no JDK 'brew install openjdk@17, or set JAVA_HOME (needed for tv-test, tv-apk)'; fi; \
	 if command -v "$(ADB)" >/dev/null; then ok adb '$(ADB)'; else no adb 'install platform-tools (needed for tv-install)'; fi; \
	 p=$$(sed -n 's/.*android:targetSdkVersion="\([0-9]*\)".*/\1/p' android/tv/src/main/AndroidManifest.xml); \
	 if [ -f "$(ANDROID_HOME)/platforms/android-$$p/android.jar" ]; then ok platform "android-$$p (CI's)"; \
	 else no platform "android-$$p missing: sdkmanager 'platforms;android-$$p' (tv-apk falls back to another)"; fi; \
	 if [ -n "$(TV_ADDR)" ]; then ok 'TV address' '$(TV_ADDR)'; else no 'TV address' 'set TV_ADDR in .local.mk for tv-connect (optional)'; fi

# --- Desktop ---------------------------------------------------------------

build: ## Debug build of everything
	$(CARGO) build --workspace

release: ## Release build of the seedpipe binary
	$(CARGO) build --release -p seedpipe
	@# Rust 1.100.1's rust-objcopy aborts on macOS (no libLLVM.dylib on its
	@# rpath), so rustc leaves the symbols in; Xcode's strip removes them.
	@if [ "$$(uname -s)" = Darwin ]; then strip $(BIN); fi
	@echo "Built $(BIN)"

hls-worker: ## Build the optional desktop GStreamer companion
	mkdir -p "$(TARGET_DIR)"
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -O2 packaging/hls/worker.c $$(pkg-config --cflags --libs gstreamer-1.0) $(LDFLAGS) -o "$(TARGET_DIR)/seedpipe-hls-worker"

hls-test: hls-worker ## Convert small test films with the GStreamer companion
	python3 packaging/hls/test/worker.py "$(TARGET_DIR)/seedpipe-hls-worker"

run: release ## Run the release binary: make run ARGS='doctor'
	$(BIN) $(ARGS)

serve: release ## Run the daemon with the web console (ARGS adds flags)
	$(BIN) serve --web-ui $(ARGS)

stream: need-magnet release ## Stream MAGNET into PLAYER (default mpv)
	$(BIN) stream '$(MAGNET)' --exec '$(PLAYER)' $(ARGS)

need-magnet:
	@[ -n "$(MAGNET)" ] || { echo "Set MAGNET='magnet:?xt=...' (or a .torrent path or URL)"; exit 2; }

# --- Checks (the same gates as CI) -----------------------------------------

test: ## Run every test
	$(CARGO) test --locked --workspace --all-features

clippy: ## Strict clippy, warnings are errors
	$(CARGO) clippy --locked --workspace --all-targets --all-features -- -D warnings

check: clippy test ## clippy + tests + the no-default-features build
	$(CARGO) build --locked -p seedpipe --no-default-features

ci: check tv-test size ## check + TV JVM tests + size gate on built Android files

# --- Container -------------------------------------------------------------

OCI_TARGET_amd64 := x86_64-unknown-linux-musl
OCI_TARGET_arm64 := aarch64-unknown-linux-musl
OCI_TARGET_armv7 := armv7-unknown-linux-musleabihf
OCI_PLATFORM_amd64 := linux/amd64
OCI_PLATFORM_arm64 := linux/arm64
OCI_PLATFORM_armv7 := linux/arm/v7

licenses: ## THIRD-PARTY-LICENSES.txt: the crates' and bundled assets' notices (cargo-about)
	bash .github/scripts/third-party-licenses.sh

image: licenses ## OCI image from a static musl build (IMAGE, IMAGE_ARCH)
	@[ -n "$(OCI_TARGET_$(IMAGE_ARCH))" ] || { echo 'IMAGE_ARCH must be amd64, arm64 or armv7'; exit 2; }
	@command -v docker >/dev/null || { echo 'docker is needed'; exit 2; }
	@command -v cargo-zigbuild >/dev/null || { echo 'cargo-zigbuild and zig are needed: pip install cargo-zigbuild ziglang'; exit 2; }
	@if command -v rustup >/dev/null; then rustup target add $(OCI_TARGET_$(IMAGE_ARCH)) >/dev/null; fi
	bash .github/scripts/build-musl.sh $(OCI_TARGET_$(IMAGE_ARCH))
	bash .github/scripts/oci-context.sh $(TARGET_DIR)/oci \
	  $(IMAGE_ARCH)=$(TARGET_DIR)/$(OCI_TARGET_$(IMAGE_ARCH))/release/seedpipe
	docker build --platform $(OCI_PLATFORM_$(IMAGE_ARCH)) -f Dockerfile -t $(IMAGE) $(TARGET_DIR)/oci
	@echo "Built $(IMAGE). Run it with packaging/docker/compose.yaml, or:"
	@echo "  docker run -d -e SEEDPIPE_TOKEN=... -v seedpipe:/data -p 7373:7373 -p 6881:6881 -p 6881:6881/udp $(IMAGE) serve --no-upnp --web-ui"

# --- Android ---------------------------------------------------------------

android-lib: ## Android .so for aarch64 and armv7 (what the APK packs)
	bash .github/scripts/build-android.sh aarch64-linux-android --lib
	bash .github/scripts/build-android.sh armv7-linux-androideabi --lib

android-cli: ## Android command-line executable for aarch64
	bash .github/scripts/build-android.sh aarch64-linux-android

android: android-lib android-cli ## Both Android builds

size: ## Size gate on the Android files and the Apple silicon binary that are built
	@for f in libseedpipe.so/aarch64-linux-android libseedpipe.so/armv7-linux-androideabi \
	          seedpipe/aarch64-linux-android seedpipe/armv7-linux-androideabi; do \
	  path="$(TARGET_DIR)/$${f#*/}/release/$${f%%/*}"; \
	  if [ -f "$$path" ]; then bash .github/scripts/size-gate.sh "$$f" "$$path" || exit 1; \
	  else echo "$$f: not built, skipped"; fi; \
	done
	@if [ "$$(uname -sm)" = "Darwin arm64" ]; then \
	  if [ -f "$(BIN)" ]; then bash .github/scripts/size-gate.sh seedpipe/aarch64-apple-darwin "$(BIN)" || exit 1; \
	  else echo "seedpipe/aarch64-apple-darwin: not built (make release), skipped"; fi; \
	fi

# --- Android TV app --------------------------------------------------------

tv-test: ## TV app JVM tests (needs a JDK)
	bash android/tv/test.sh

tv-apk: ## Build and sign the TV APK (TV_ABIS picks the ABIs)
	@p="$(TV_PLATFORM)"; \
	 if [ -z "$$p" ]; then \
	   want=android-$$(sed -n 's/.*android:targetSdkVersion="\([0-9]*\)".*/\1/p' android/tv/src/main/AndroidManifest.xml); \
	   if [ -f "$(ANDROID_HOME)/platforms/$$want/android.jar" ]; then p=$$want; \
	   else \
	     p=$$(cd "$(ANDROID_HOME)/platforms" 2>/dev/null && ls -d android-* | sort -t- -k2 -n | \
	          awk -F- '{ split($$2, v, "."); if (v[1] >= 33) last = $$0 } END { print last }'); \
	     [ -n "$$p" ] || { echo "No Android platform with API 33+ in $(ANDROID_HOME)/platforms; run: sdkmanager 'platforms;$$want'"; exit 2; }; \
	     echo "warning: $$want is not installed, compiling against $$p (CI uses $$want; sdkmanager 'platforms;$$want')"; \
	   fi; \
	 fi; \
	 SEEDPIPE_TV_PLATFORM=$$p SEEDPIPE_TV_ABIS='$(TV_ABIS)' bash android/tv/build.sh

tv-connect: ## adb connect to TV_ADDR
	@[ -n "$(TV_ADDR)" ] || { echo 'Set TV_ADDR=host:port (or put it in .local.mk)'; exit 2; }
	$(ADB) connect $(TV_ADDR)

tv-install: ## Install the built APK on the connected TV
	@[ -f "$(TV_APK)" ] || { echo "No $(TV_APK): run make tv-apk first"; exit 2; }
	$(ADB) install -r $(TV_APK)

tv-start: ## Start the TV app
	$(ADB) shell am start -n $(TV_PACKAGE)/.LibraryActivity

tv-stop: ## Force-stop the TV app
	$(ADB) shell am force-stop $(TV_PACKAGE)

tv-logs: ## Follow the TV app's log (tag Seedpipe)
	$(ADB) logcat -s Seedpipe:V AndroidRuntime:E

tv: tv-apk tv-install tv-start ## Build, install and start the TV app

clean: ## Remove build output (cargo clean)
	$(CARGO) clean
