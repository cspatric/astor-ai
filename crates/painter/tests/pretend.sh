#!/bin/sh
# Stands in for the program that paints. It does what the prompt says, and what
# it leaves instead of a picture is what it was told.
told="$*"
while [ $# -gt 1 ]; do
  case $1 in
    --prompt-file) prompt=$(cat "$2") ;;
    -o) painted=$2 ;;
  esac
  shift
done
printf '[I] loading\n  |==> | 4/4 - 9.00it/s\033[K\n[I] sampling started: method=euler, steps=4\n'
case $prompt in
  *fail*) exit 1 ;;
  *slow*) exec sleep 60 ;;
esac
for step in 1 2 3 4; do
  printf '\r  |=> | 3/32 - 1.02GB/s\033[K\r  |==> | %s/4 - 16.30s/it\033[K' $step
  sleep 0.02
done
printf '\n[I] finishing\n  |=> | 1/4 - 2.00it/s\033[K\n'
printf '%s\n%s' "$told" "$prompt" > "$painted"
