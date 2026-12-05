// Runs a step under pace, a scheduler for heavy developer commands, when pace
// is installed; otherwise, or with PACE=0, runs it directly. Either way the
// command's exit status and output are its own. Written by `pace init node`.
// Use: spawn(...withPace("pnpm", ["test"]), options)
import { spawnSync } from "node:child_process";

let paceInstalled;
export function withPace(command, args = []) {
  if (process.env.PACE === "0") return [command, args];
  if (paceInstalled === undefined) {
    const version = spawnSync("pace", ["--version"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
      timeout: 5000,
    });
    paceInstalled = version.status === 0 && /^pace /.test(version.stdout ?? "");
  }
  return paceInstalled ? ["pace", ["--", command, ...args]] : [command, args];
}
