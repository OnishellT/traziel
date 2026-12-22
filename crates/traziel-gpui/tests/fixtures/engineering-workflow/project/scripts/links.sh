#!/bin/sh
# Checks that every relative link in docs/ points at a file. Prints totals only.
pass=0
fail=0
for target in $(grep -oh '](\([^)#:]*\))' docs/*.md | sed 's/^](//; s/)$//'); do
  if [ -e "docs/$target" ]; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    echo "missing: $target"
  fi
done
echo "$pass passed, $fail failed"
[ "$fail" -eq 0 ]
