#!/usr/bin/env bash
# Runs `cargo test` with the given arguments, for CI on Windows.
#
# A test that hangs inside Windows can't always be ended, and then CI gives up
# on the whole machine and loses the log. So if the tests take longer than they
# ever should, this prints where each of their threads is, and fails.
set -uo pipefail

minutes=${TEST_MINUTES:-14}
log=$(mktemp)

cargo test "$@" >"$log" 2>&1 &
tests=$!
tail -n +1 -f "$log" &
output=$!

for ((second = 0; second < minutes * 60; second += 5)); do
  kill -0 "$tests" 2>/dev/null || break
  sleep 5
done

if kill -0 "$tests" 2>/dev/null; then
  result=1
  echo "::error::The tests were still running after $minutes minutes"
  powershell.exe -NoProfile -Command '
    $debugger = "${env:ProgramFiles(x86)}\Windows Kits\10\Debuggers\x64\cdb.exe"
    Get-Process | Where-Object Path -like "*\target\debug\deps\*" | ForEach-Object {
      "=== $($_.Name), process $($_.Id)"
      if (Test-Path $debugger) { & $debugger -pv -p $_.Id -c "~*k; q" }
    }'
else
  wait "$tests"
  result=$?
  # So that the last lines are printed too.
  sleep 2
fi
kill "$output"
exit "$result"
