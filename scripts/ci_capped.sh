#!/usr/bin/env bash
# Runs a CI step's script ($1) in a cgroup of its own, capped at CI_MEMORY_MAX of memory
# (default 13G of the runner's 15.7 GB), so that when its memory and swap run out the kernel
# ends one of its processes, which the step's log then names, while the runner and the system
# keep the memory they need to answer GitHub (#3190). Where cgroup v2's memory controller isn't
# there, it runs the script unconfined, with a warning. As a step's shell:
#   shell: bash scripts/ci_capped.sh {0}
set -u
cg=/sys/fs/cgroup/proofkin-evidence
max=${CI_MEMORY_MAX:-13G}
if grep -qw memory /sys/fs/cgroup/cgroup.subtree_control 2> /dev/null \
  && sudo mkdir -p "$cg" \
  && echo "$max" | sudo tee "$cg/memory.max" > /dev/null \
  && echo $$ | sudo tee "$cg/cgroup.procs" > /dev/null; then
  echo "This step runs in $cg, at most $max of memory."
else
  echo "::warning::couldn't cap this step's memory: it runs unconfined (#3190)"
fi
exec bash -e "$1"
