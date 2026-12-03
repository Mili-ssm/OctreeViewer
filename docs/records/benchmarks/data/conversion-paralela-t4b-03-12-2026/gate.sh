#!/usr/bin/env bash
# wait (max 600 s) until 1-min load < 1.5, then run
for i in $(seq 300); do awk '{exit !($1<1.5)}' /proc/loadavg && break; sleep 2; done
exec "$@"
