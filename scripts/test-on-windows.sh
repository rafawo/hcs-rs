#!/usr/bin/env bash
# Runs `cargo test` with the given arguments, for CI on Windows.
#
# A test that hangs inside Windows can't always be ended, and then CI gives up
# on the whole machine and loses the log. So if the tests take longer than they
# ever should, this prints which ones haven't finished and where their threads
# are, and fails.
set -uo pipefail

minutes=${TEST_MINUTES:-20}
log=${TEST_LOG:-$(mktemp)}

if [[ -n ${GITHUB_ACTIONS:-} ]]; then
  # GitHub's Windows images start KtlLogger, a driver of Azure Service Fabric.
  # When a container ends, it sometimes reads through a null pointer, and then
  # Windows crashes and the machine is lost without a log. No test needs it.
  sc.exe stop KtlLogger
  # About one machine in ten has a processor of AMD's family 26. Such a machine
  # stops answering within minutes if several VMs run on it at a time, or one that
  # has VMs of its own.
  if [[ ${PROCESSOR_IDENTIFIER:-} == "AMD64 Family 26 Model 2 "* ]]; then
    export RUST_TEST_THREADS=1
    [[ " $* " != *" -- "* ]] || set -- "$@" --skip can_run_vms_of_its_own
  fi
fi

cargo test "$@" >"$log" 2>&1 &
tests=$!
tail -n +1 -f "$log" &
output=$!

for ((second = 0; second < minutes * 60; second += 5)); do
  kill -0 "$tests" 2>/dev/null || break
  sleep 5
done

if kill -0 "$tests" 2>/dev/null; then
  echo "::error::The tests were still running after $minutes minutes"
  # Who looks at a program that hangs inside Windows can hang too, so nothing
  # waits for this.
  state=$(mktemp)
  powershell.exe -NoProfile -ExecutionPolicy Bypass \
    -File "$(cygpath -w "$(dirname "$0")/what-hangs.ps1")" "$(cygpath -w "$log")" \
    >"$state" 2>&1 &
  state_writer=$!
  for ((second = 0; second < 120; second += 2)); do
    kill -0 "$state_writer" 2>/dev/null || break
    sleep 2
  done
  cat "$state"
  kill "$output"
  exit 1
fi

wait "$tests"
result=$?
# So that the last lines are printed too.
sleep 2
kill "$output"
# That there is no test with a name is no error for Rust.
if [[ " $* " == *" --ignored "* ]] && ! grep -aq "ok\. [1-9][0-9]* passed" "$log"; then
  echo "::error::None of the tests ran"
  exit 1
fi
exit "$result"
