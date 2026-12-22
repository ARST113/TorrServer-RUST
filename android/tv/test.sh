#!/usr/bin/env bash
# Run the TV app's JVM tests with only a JDK 17+: the plain-Java classes below (no android.*
# and no org.json, so no Android runtime is needed) and src/test/java, run by its Tests class.
# A class listed here that starts using Android fails to compile, which keeps it testable.
set -euo pipefail

app=$(cd "$(dirname "$0")" && pwd)
# Cases shared with the server's Rust tests (where a torrent starts playing, how search folds text).
cases="$app/../../crates/httpd/testdata/start_file.txt"
search="$app/../../crates/httpd/testdata/search_fold.txt"
main="$app/src/main/java/io/seedpipe/tv"
plain=(BufferChoice CacheBurst Canvas Episodes ExitReasons Format I18n I18nRu I18nUk I18nBe I18nFr I18nZh Links MediaTypes MemoryPressure PosterCache PosterHosts Search StartFile StreamWatch Subtitle Updates Video WatchNextPlan Wrap)
java_bin=${JAVA_HOME:+$JAVA_HOME/bin/}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

sources=()
for name in "${plain[@]}"; do sources+=("$main/$name.java"); done
while IFS= read -r -d '' source; do sources+=("$source"); done \
  < <(find "$app/src/test/java" -type f -name '*.java' -print0)
"${java_bin}javac" --release 17 -encoding UTF-8 -Xlint:all -d "$work" "${sources[@]}"
"${java_bin}java" -ea -Dstart_file_cases="$cases" -Dsearch_fold_cases="$search" -cp "$work" io.seedpipe.tv.Tests
