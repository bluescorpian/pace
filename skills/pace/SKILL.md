---
name: pace
description: Queues heavy developer commands (test suites, typechecks, builds, lints) machine-wide with pace, so that many agents, subagents and worktrees running them at once do not exhaust memory or CPU. Use before running a heavy command on a machine where other agents or sessions may be doing the same, when commands are being OOM-killed or the machine is swapping, or when asked to set up pace.
license: MIT
compatibility: Needs the pace binary on PATH (https://github.com/bluescorpian/pace); runs on Linux, macOS and Windows.
---

# pace

This skill holds no rule of its own: the installed binary prints the rule
for its own version, so the two cannot disagree.

1. Run `pace --version`.
2. If it prints `pace <version>`, run `pace setup --print` and follow the
   rule it prints for every heavy command from now on. If the user has
   not run `pace setup`, suggest it: it wires their coding agents (the
   Claude Code plugin, or the rule in each harness's global instructions)
   so the rule holds in sessions without this skill.
3. If `pace` is not found, run heavy commands as usual and tell the user
   pace is not installed. Install it only if they ask, by the Install
   section of https://github.com/bluescorpian/pace#install, then go back
   to step 1.
