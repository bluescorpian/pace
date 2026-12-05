#!/bin/sh
# Runs COMMAND under pace, a scheduler for heavy developer commands, when pace
# is installed; otherwise, or with PACE=0, runs it directly. Either way the
# command's exit status and output are its own. Written by `pace init sh`.
# Usage: pace.sh COMMAND [ARGS...]
if [ $# -eq 0 ]; then
    echo "usage: $0 COMMAND [ARGS...]" >&2
    exit 2
fi
if [ "${PACE:-}" != 0 ]; then
    case $(pace --version </dev/null 2>/dev/null) in
        "pace "*) exec pace -- "$@" ;;
    esac
fi
exec "$@"
