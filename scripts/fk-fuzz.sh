#!/usr/bin/env bash
# Foreign key comparison fuzzing: random workloads from fk-fuzz-gen.py run
# through sqlite3 and through Little SQL, each in a fresh directory.
# Compared: standard output, standard error (sqlite3's lines pointing at the
# failing token dropped) and `sqlite3 main.db .dump` of both files.
#
#   scripts/fk-fuzz.sh [FIRST [LAST]]     (default seeds 1 to 200)
#
# A seed that differs is kept in a temporary directory, whose path is
# printed, with t.sql, a.out / a.err (sqlite3) and b.out / b.err.
set -euo pipefail
cd "$(dirname "$0")/.."
LSQL="$PWD/target/release/littlesql"
[ -x "$LSQL" ] || cargo build --release -q -p littlesql-cli
first=${1:-1}
last=${2:-200}
T="$(mktemp -d)"
fails=0
for s in $(seq "$first" "$last"); do
  d="$T/$s"
  mkdir -p "$d/a" "$d/b"
  python3 scripts/fk-fuzz-gen.py "$s" > "$d/t.sql"
  (cd "$d/a" && sqlite3 main.db < ../t.sql > ../a.out 2> ../a.err0 || true)
  grep -v 'error here\|^  ' "$d/a.err0" > "$d/a.err" || true
  (cd "$d/b" && timeout 60 "$LSQL" main.db < ../t.sql > ../b.out 2> ../b.err || true)
  if diff -q "$d/a.out" "$d/b.out" > /dev/null &&
     diff -q "$d/a.err" "$d/b.err" > /dev/null &&
     diff -q <(sqlite3 "$d/a/main.db" .dump) <(sqlite3 "$d/b/main.db" .dump) > /dev/null; then
    rm -rf "$d"
  else
    echo "seed $s differs: $d"
    fails=$((fails + 1))
  fi
done
echo "foreign key fuzz: seeds $first to $last, $fails differ"
[ "$fails" -eq 0 ] && rm -rf "$T"
[ "$fails" -eq 0 ]
