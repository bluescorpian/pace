# How pace decides what starts

Not a fixed number of slots: a slot count either wastes a large machine
or overloads it with one big build. Each number below is a setting in
`config.toml`, documented with its reason in
[src/settings.rs](../src/settings.rs).

- **Memory from history.** Each command's need is learned from the peaks
  of its recorded runs, looked up by directory, repository, then program;
  a command never seen gets a default (4G) or `--mem`. A command starts
  only if that fits in what is free after counting what running jobs
  have been promised and not yet grown into.
- **CPU.** Each job is booked the mean cores its recent runs used (a
  command never seen books the whole machine), and starts only if its
  booking fits beside the others'. If its last run kept nearly all the
  cores it was told busy on average, it is booked one more, so a booking
  lowered by one slow run can climb back. That is the default rule; the
  `cpu_rule` setting switches to one that watches measured CPU use, or
  leaves CPU out. Under the default rule the job is told its booking
  through `PACE_CORES` and the tools' own parallelism variables (Cargo's
  `CARGO_BUILD_JOBS`, Go's `GOMAXPROCS`, nextest's and others; the table
  is in [src/cpu.rs](../src/cpu.rs)), each set only if not already set.
  It runs at lowered priority: nice 10 on Linux and macOS, below normal
  on Windows.
- **Order.** Priority classes (urgent, normal, bulk), then shortest
  first, with aging so nothing starves; `pace bump` moves a job up
  ([priorities](usage.md#priorities)).
- **Guards.** On Linux, memory pressure (the kernel's pressure stall
  information) holds new starts while available memory is also low, and
  commands never seen before start at least 15 seconds apart. A job with
  nothing else running is held at most 5 minutes, then starts with a
  warning.
- **Limits.** A run past 5 times its command's longest recorded success
  (at least 10 minutes; 3 hours for a command never seen) is stopped with
  exit status 124, so a hung test does not hold its place forever.

`pace why COMMAND` shows these numbers for one command right now, without
starting it.

Why each of these went the way it did, and what was rejected:
[the design](design/README.md).
