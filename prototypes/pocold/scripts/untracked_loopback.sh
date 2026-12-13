# Sourced by the Observer load-test CI step (.github/workflows/five-device-build.yml), never run on a server.
#
# The test's flood opens 15,000-60,000 loopback connections a second; where the runner's netfilter tracks
# connections, its table fills and drops SYNs below TCP (job 151044959269; PR #139 merge-readiness report §10). For
# that one test only, `untrack_loopback` exempts loopback traffic from tracking (raw-table NOTRACK on lo) and
# `restore_loopback` removes exactly the two rules it added. The removal is bound to the step's own shell:
#   * success: the step calls restore_loopback after the test;
#   * failure: `set -e` exits the step, and the EXIT trap restores;
#   * cancellation (the runner's SIGINT, then SIGTERM, to the step's process): the INT/TERM trap restores at once and
#     ends the step (the background subshell is signalled; the runner stops what is left of the test), provided the
#     test runs in the background and the step `wait`s for it (a trap waits for a foreground command to end; `wait` is
#     interrupted). Checked: the rules are gone within 0.5 s of either signal.
# Do not apply this to production hosts: an Observer's firewall design is a separate security task.
LOOPBACK_UNTRACKED=no

restore_loopback() {
  if [ "$LOOPBACK_UNTRACKED" = yes ]; then
    LOOPBACK_UNTRACKED=no
    sudo iptables -t raw -D OUTPUT -o lo -j NOTRACK 2>/dev/null || true
    sudo iptables -t raw -D PREROUTING -i lo -j NOTRACK 2>/dev/null || true
    echo "loopback connection tracking restored ($(sudo iptables -t raw -S | grep -c -- '-j NOTRACK') NOTRACK rules left in the raw table)"
  fi
}

untrack_loopback() {
  if [ "$(uname -s)" != Linux ] || [ ! -e /proc/sys/net/netfilter/nf_conntrack_count ]; then
    echo "no netfilter connection tracking here: nothing to exempt"
    return 0
  fi
  trap restore_loopback EXIT
  trap 'restore_loopback; kill $(jobs -p) 2>/dev/null; exit 130' INT TERM
  # Set before the inserts, so a failure between them still removes whichever was added.
  LOOPBACK_UNTRACKED=yes
  sudo iptables -t raw -I OUTPUT -o lo -j NOTRACK
  sudo iptables -t raw -I PREROUTING -i lo -j NOTRACK
  echo "loopback untracked for this test: conntrack $(cat /proc/sys/net/netfilter/nf_conntrack_count) of $(cat /proc/sys/net/netfilter/nf_conntrack_max)"
}
